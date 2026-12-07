use std::collections::HashMap;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_buffer_params_v1::{
    self, ZwpLinuxBufferParamsV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::{
    self, ZwpLinuxDmabufFeedbackV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_v1::{
    self, ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::viewporter::server::wp_viewport::{self, WpViewport};
use wayland_protocols::wp::viewporter::server::wp_viewporter::{self, WpViewporter};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_buffer::{self, WlBuffer};
use wayland_server::protocol::wl_compositor::{self, WlCompositor};
use wayland_server::protocol::wl_region::{self, WlRegion};
use wayland_server::protocol::wl_shm::{self, WlShm};
use wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_server::protocol::wl_subcompositor::{self, WlSubcompositor};
use wayland_server::protocol::wl_subsurface::{self, WlSubsurface};
use wayland_server::protocol::wl_surface::{self, WlSurface};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};

use super::feedback::encode_table;

pub(crate) const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub(crate) subcompositor: bool,
    pub(crate) viewporter: bool,
    pub(crate) dmabuf_version: Option<u32>,
    pub(crate) formats: Vec<(u32, u64)>,
    pub(crate) refuse_buffers: bool,
    pub(crate) shm_formats: Option<Vec<wl_shm::Format>>,
    pub(crate) defer_created: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            subcompositor: true,
            viewporter: true,
            dmabuf_version: Some(4),
            formats: vec![(u32::from_le_bytes(*b"AR24"), 0x0300_0000_0060_6014)],
            refuse_buffers: false,
            shm_formats: Some(vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888]),
            defer_created: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    Attach { surface: u32, buffer: Option<u32> },
    Damage { surface: u32 },
    Commit { surface: u32 },
    Position { x: i32, y: i32 },
    Destination { width: i32, height: i32 },
    Sync,
    Desync,
    InputRegionEmpty { surface: u32 },
    BufferCreated(Buffer),
    BufferDestroyed(u32),
    SubsurfaceCreated { surface: u32, parent: u32 },
    SubsurfaceDestroyed,
    PlaceBelow,
    PlaceAbove,
    ShmPoolCreated { size: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Buffer {
    pub(crate) id: u32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) format: u32,
    pub(crate) modifier: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SurfaceState {
    buffer: Option<u32>,
    destination: Option<(i32, i32)>,
}

#[derive(Debug, Default, Clone)]
struct Pending {
    buffer: Option<Option<u32>>,
    destination: Option<(i32, i32)>,
}

#[derive(Debug, Default)]
struct Surface {
    pending: Pending,
    cached: Option<Pending>,
    current: SurfaceState,
    parent: Option<u32>,
    sync: bool,
    pending_position: Option<(i32, i32)>,
    position: (i32, i32),
}

struct ShmBuffer {
    fd: OwnedFd,
    offset: i32,
    stride: i32,
}

#[derive(Default)]
pub(crate) struct Model {
    pub(crate) requests: Vec<Request>,
    surfaces: HashMap<u32, Surface>,
    buffers: HashMap<u32, Buffer>,
    shm: HashMap<u32, ShmBuffer>,
    held: Vec<u32>,
    parent_commits: u64,
    deferred: usize,
}

impl Model {
    fn apply(surface: &mut Surface, pending: Pending) -> Option<u32> {
        let previous = surface.current.buffer;
        if let Some(buffer) = pending.buffer {
            surface.current.buffer = buffer;
        }
        if let Some(destination) = pending.destination {
            surface.current.destination = Some(destination);
        }
        previous.filter(|previous| Some(*previous) != surface.current.buffer)
    }

    fn merge(cached: Option<Pending>, pending: Pending) -> Pending {
        let mut merged = cached.unwrap_or_default();
        if pending.buffer.is_some() {
            merged.buffer = pending.buffer;
        }
        if pending.destination.is_some() {
            merged.destination = pending.destination;
        }
        merged
    }

    fn commit(&mut self, id: u32) {
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        let pending = std::mem::take(&mut surface.pending);
        let mut replaced = Vec::new();
        match surface.parent {
            Some(_) if surface.sync => {
                surface.cached = Some(Self::merge(surface.cached.take(), pending));
            }
            Some(_) => {
                let merged = Self::merge(surface.cached.take(), pending);
                replaced.extend(Self::apply(surface, merged));
            }
            None => {
                replaced.extend(Self::apply(surface, pending));
                self.parent_commits += 1;
                for child in self.surfaces.values_mut() {
                    if child.parent != Some(id) {
                        continue;
                    }
                    if let Some(position) = child.pending_position.take() {
                        child.position = position;
                    }
                    if child.sync
                        && let Some(cached) = child.cached.take()
                    {
                        replaced.extend(Self::apply(child, cached));
                    }
                }
            }
        }
        for surface in self.surfaces.values() {
            if let Some(buffer) = surface.current.buffer
                && !self.held.contains(&buffer)
            {
                self.held.push(buffer);
            }
        }
        let _ = replaced;
    }

    pub(crate) fn shown(&self, surface: u32) -> Option<Buffer> {
        let buffer = self.surfaces.get(&surface)?.current.buffer?;
        self.buffers.get(&buffer).copied()
    }

    pub(crate) fn destination(&self, surface: u32) -> Option<(i32, i32)> {
        self.surfaces.get(&surface)?.current.destination
    }

    pub(crate) fn position(&self, surface: u32) -> Option<(i32, i32)> {
        self.surfaces.get(&surface).map(|surface| surface.position)
    }

    pub(crate) fn buffers(&self) -> Vec<Buffer> {
        let mut buffers: Vec<Buffer> = self.buffers.values().copied().collect();
        buffers.sort_by_key(|buffer| buffer.id);
        buffers
    }

    pub(crate) fn parent_commits(&self) -> u64 {
        self.parent_commits
    }

    pub(crate) fn shm_bytes(&self, buffer: u32) -> Option<Vec<u8>> {
        let described = self.buffers.get(&buffer)?;
        let shm = self.shm.get(&buffer)?;
        let row = usize::try_from(described.width).ok()? * 4;
        let mut bytes = Vec::with_capacity(row * usize::try_from(described.height).ok()?);
        let file = std::fs::File::from(shm.fd.try_clone().ok()?);
        for line in 0..described.height {
            let mut chunk = vec![0u8; row];
            let at = u64::try_from(shm.offset + line * shm.stride).ok()?;
            file.read_exact_at(&mut chunk, at).ok()?;
            bytes.extend_from_slice(&chunk);
        }
        Some(bytes)
    }

    pub(crate) fn deferred(&self) -> usize {
        self.deferred
    }

    pub(crate) fn count(&self, matches: impl Fn(&Request) -> bool) -> usize {
        self.requests
            .iter()
            .filter(|request| matches(request))
            .count()
    }
}

enum Command {
    ReleaseUnshown,
    PostError,
    AnswerCreated,
}

struct Deferred {
    params: ZwpLinuxBufferParamsV1,
    width: i32,
    height: i32,
    format: u32,
    modifier: u64,
}

struct State {
    model: Arc<Mutex<Model>>,
    config: Config,
    buffers: HashMap<u32, WlBuffer>,
    subsurfaces: Vec<WlSubsurface>,
    deferred: Vec<Deferred>,
}

struct ClientState;

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

pub(crate) struct Compositor {
    model: Arc<Mutex<Model>>,
    commands: Arc<Mutex<Vec<Command>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Compositor {
    pub(crate) fn start(config: Config) -> (Self, UnixStream) {
        let (server, client) = UnixStream::pair().expect("a socket pair");
        let model: Arc<Mutex<Model>> = Arc::default();
        let commands: Arc<Mutex<Vec<Command>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let model = Arc::clone(&model);
            let commands = Arc::clone(&commands);
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("test-compositor".into())
                .spawn(move || serve(config, server, model, commands, stop))
                .expect("the test compositor starts")
        };
        (
            Self {
                model,
                commands,
                stop,
                thread: Some(thread),
            },
            client,
        )
    }

    pub(crate) fn read<T>(&self, read: impl FnOnce(&Model) -> T) -> T {
        read(&self.model.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn wait(&self, what: &str, until: impl Fn(&Model) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            if self.read(&until) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let requests = self.read(|model| model.requests.clone());
        panic!("the compositor never saw {what}; it received {requests:?}");
    }

    pub(crate) fn release_unshown(&self) {
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Command::ReleaseUnshown);
    }

    pub(crate) fn answer_created(&self) {
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Command::AnswerCreated);
    }

    pub(crate) fn post_error(&self) {
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Command::PostError);
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    config: Config,
    socket: UnixStream,
    model: Arc<Mutex<Model>>,
    commands: Arc<Mutex<Vec<Command>>>,
    stop: Arc<AtomicBool>,
) {
    let mut display: Display<State> = Display::new().expect("a test display");
    let handle = display.handle();
    handle.create_global::<State, WlCompositor, ()>(6, ());
    if config.subcompositor {
        handle.create_global::<State, WlSubcompositor, ()>(1, ());
    }
    if config.viewporter {
        handle.create_global::<State, WpViewporter, ()>(1, ());
    }
    if let Some(version) = config.dmabuf_version {
        handle.create_global::<State, ZwpLinuxDmabufV1, ()>(version, ());
    }
    if config.shm_formats.is_some() {
        handle.create_global::<State, WlShm, ()>(1, ());
    }
    let mut handle = display.handle();
    handle
        .insert_client(socket, Arc::new(ClientState))
        .expect("the test client joins");
    let mut state = State {
        model,
        config,
        buffers: HashMap::new(),
        subsurfaces: Vec::new(),
        deferred: Vec::new(),
    };
    while !stop.load(Ordering::SeqCst) {
        let _ = display.dispatch_clients(&mut state);
        let queued: Vec<Command> =
            std::mem::take(&mut *commands.lock().unwrap_or_else(PoisonError::into_inner));
        for command in queued {
            match command {
                Command::ReleaseUnshown => state.release_unshown(),
                Command::AnswerCreated => state.answer_created(&handle),
                Command::PostError => {
                    if let Some(subsurface) = state.subsurfaces.last() {
                        subsurface.post_error(wl_subsurface::Error::BadSurface, "test error");
                    }
                }
            }
        }
        let _ = display.flush_clients();
        let fd = display.backend().poll_fd().as_raw_fd();
        let mut fds = [libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        }];
        unsafe { libc::poll(fds.as_mut_ptr(), 1, 5) };
    }
}

impl State {
    fn model(&self) -> std::sync::MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer_created(&mut self, handle: &DisplayHandle) {
        for deferred in std::mem::take(&mut self.deferred) {
            let Some(client) = deferred.params.client() else {
                continue;
            };
            self.create_buffer(&client, handle, &deferred);
        }
    }

    fn create_buffer(&mut self, client: &Client, handle: &DisplayHandle, request: &Deferred) {
        let Ok(buffer) = client.create_resource::<WlBuffer, (), State>(handle, 1, ()) else {
            request.params.failed();
            return;
        };
        let id = buffer.id().protocol_id();
        let described = Buffer {
            id,
            width: request.width,
            height: request.height,
            format: request.format,
            modifier: request.modifier,
        };
        request.params.created(&buffer);
        self.buffers.insert(id, buffer);
        let mut model = self.model();
        model.buffers.insert(id, described);
        model.requests.push(Request::BufferCreated(described));
    }

    fn release_unshown(&mut self) {
        let mut model = self.model();
        let shown: Vec<u32> = model
            .surfaces
            .values()
            .filter_map(|surface| surface.current.buffer)
            .collect();
        let held = std::mem::take(&mut model.held);
        let (keep, release): (Vec<u32>, Vec<u32>) =
            held.into_iter().partition(|buffer| shown.contains(buffer));
        model.held = keep;
        drop(model);
        for buffer in release {
            if let Some(resource) = self.buffers.get(&buffer) {
                resource.release();
            }
        }
    }
}

impl GlobalDispatch<WlCompositor, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlCompositor>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl GlobalDispatch<WlSubcompositor, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlSubcompositor>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl GlobalDispatch<WpViewporter, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WpViewporter>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl GlobalDispatch<ZwpLinuxDmabufV1, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpLinuxDmabufV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WlCompositor, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlCompositor,
        request: wl_compositor::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                let surface = data_init.init(id, ());
                state
                    .model()
                    .surfaces
                    .insert(surface.id().protocol_id(), Surface::default());
            }
            wl_compositor::Request::CreateRegion { id } => {
                data_init.init(id, Mutex::new(false));
            }
            _ => {}
        }
    }
}

impl Dispatch<WlRegion, Mutex<bool>> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlRegion,
        request: wl_region::Request,
        added: &Mutex<bool>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wl_region::Request::Add { .. } = request {
            *added.lock().unwrap_or_else(PoisonError::into_inner) = true;
        }
    }
}

impl Dispatch<WlSurface, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        surface: &WlSurface,
        request: wl_surface::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let id = surface.id().protocol_id();
        let mut model = state.model();
        match request {
            wl_surface::Request::Attach { buffer, .. } => {
                let buffer = buffer.map(|buffer| buffer.id().protocol_id());
                model.requests.push(Request::Attach {
                    surface: id,
                    buffer,
                });
                if let Some(surface) = model.surfaces.get_mut(&id) {
                    surface.pending.buffer = Some(buffer);
                }
            }
            wl_surface::Request::DamageBuffer { .. } => {
                model.requests.push(Request::Damage { surface: id });
            }
            wl_surface::Request::Commit => {
                model.requests.push(Request::Commit { surface: id });
                model.commit(id);
            }
            wl_surface::Request::SetInputRegion { region } => {
                let empty = region.is_some_and(|region| {
                    region
                        .data::<Mutex<bool>>()
                        .is_some_and(|added| !*added.lock().unwrap_or_else(PoisonError::into_inner))
                });
                if empty {
                    model
                        .requests
                        .push(Request::InputRegionEmpty { surface: id });
                }
            }
            wl_surface::Request::Destroy => {
                model.surfaces.remove(&id);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSubcompositor, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlSubcompositor,
        request: wl_subcompositor::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wl_subcompositor::Request::GetSubsurface {
            id,
            surface,
            parent,
        } = request
        {
            let child = surface.id().protocol_id();
            let parent = parent.id().protocol_id();
            let subsurface = data_init.init(id, child);
            state.subsurfaces.push(subsurface);
            let mut model = state.model();
            model.requests.push(Request::SubsurfaceCreated {
                surface: child,
                parent,
            });
            if let Some(surface) = model.surfaces.get_mut(&child) {
                surface.parent = Some(parent);
                surface.sync = true;
            }
        }
    }
}

impl Dispatch<WlSubsurface, u32> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlSubsurface,
        request: wl_subsurface::Request,
        surface: &u32,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let mut model = state.model();
        match request {
            wl_subsurface::Request::SetPosition { x, y } => {
                model.requests.push(Request::Position { x, y });
                if let Some(surface) = model.surfaces.get_mut(surface) {
                    surface.pending_position = Some((x, y));
                }
            }
            wl_subsurface::Request::SetSync => {
                model.requests.push(Request::Sync);
                if let Some(surface) = model.surfaces.get_mut(surface) {
                    surface.sync = true;
                }
            }
            wl_subsurface::Request::SetDesync => {
                model.requests.push(Request::Desync);
                if let Some(surface) = model.surfaces.get_mut(surface) {
                    surface.sync = false;
                }
            }
            wl_subsurface::Request::PlaceBelow { .. } => {
                model.requests.push(Request::PlaceBelow);
            }
            wl_subsurface::Request::PlaceAbove { .. } => {
                model.requests.push(Request::PlaceAbove);
            }
            wl_subsurface::Request::Destroy => {
                model.requests.push(Request::SubsurfaceDestroyed);
                if let Some(surface) = model.surfaces.get_mut(surface) {
                    surface.parent = None;
                    surface.current = SurfaceState::default();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WpViewporter, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WpViewporter,
        request: wp_viewporter::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_viewporter::Request::GetViewport { id, surface } = request {
            data_init.init(id, surface.id().protocol_id());
        }
    }
}

impl Dispatch<WpViewport, u32> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WpViewport,
        request: wp_viewport::Request,
        surface: &u32,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wp_viewport::Request::SetDestination { width, height } = request {
            let mut model = state.model();
            model.requests.push(Request::Destination { width, height });
            if let Some(surface) = model.surfaces.get_mut(surface) {
                surface.pending.destination = Some((width, height));
            }
        }
    }
}

#[derive(Default)]
struct Params {
    planes: Mutex<Vec<(u32, u64)>>,
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpLinuxDmabufV1,
        request: zwp_linux_dmabuf_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwp_linux_dmabuf_v1::Request::CreateParams { params_id } => {
                data_init.init(params_id, Params::default());
            }
            zwp_linux_dmabuf_v1::Request::GetDefaultFeedback { id } => {
                let feedback = data_init.init(id, ());
                send_feedback(&feedback, &state.config.formats);
            }
            _ => {}
        }
    }
}

fn send_feedback(feedback: &ZwpLinuxDmabufFeedbackV1, formats: &[(u32, u64)]) {
    let table = encode_table(formats);
    let mut file = tempfile::tempfile().expect("a format table file");
    file.write_all(&table).expect("the format table is written");
    feedback.format_table(file.as_fd(), u32::try_from(table.len()).unwrap_or(0));
    feedback.main_device(vec![0u8; 8]);
    feedback.tranche_target_device(vec![0u8; 8]);
    feedback.tranche_flags(zwp_linux_dmabuf_feedback_v1::TrancheFlags::empty());
    let indices: Vec<u8> = (0..formats.len())
        .flat_map(|index| u16::try_from(index).unwrap_or(0).to_ne_bytes())
        .collect();
    feedback.tranche_formats(indices);
    feedback.tranche_done();
    feedback.done();
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpLinuxDmabufFeedbackV1,
        _: zwp_linux_dmabuf_feedback_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, Params> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        params: &ZwpLinuxBufferParamsV1,
        request: zwp_linux_buffer_params_v1::Request,
        data: &Params,
        handle: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwp_linux_buffer_params_v1::Request::Add {
                plane_idx,
                modifier_hi,
                modifier_lo,
                ..
            } => {
                data.planes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((
                        plane_idx,
                        (u64::from(modifier_hi) << 32) | u64::from(modifier_lo),
                    ));
            }
            zwp_linux_buffer_params_v1::Request::Create {
                width,
                height,
                format,
                ..
            } => {
                if state.config.refuse_buffers {
                    params.failed();
                    return;
                }
                let modifier = data
                    .planes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .first()
                    .map_or(0, |(_, modifier)| *modifier);
                let request = Deferred {
                    params: params.clone(),
                    width,
                    height,
                    format,
                    modifier,
                };
                if state.config.defer_created {
                    state.deferred.push(request);
                    state.model().deferred += 1;
                    return;
                }
                state.create_buffer(client, handle, &request);
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<WlShm, ()> for State {
    fn bind(
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlShm>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let shm = data_init.init(resource, ());
        for format in state.config.shm_formats.clone().unwrap_or_default() {
            shm.format(format);
        }
    }
}

impl Dispatch<WlShm, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlShm,
        request: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, size } = request {
            state
                .model()
                .requests
                .push(Request::ShmPoolCreated { size });
            data_init.init(id, Mutex::new(Some(fd)));
        }
    }
}

impl Dispatch<WlShmPool, Mutex<Option<OwnedFd>>> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlShmPool,
        request: wl_shm_pool::Request,
        fd: &Mutex<Option<OwnedFd>>,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer {
            id,
            offset,
            width,
            height,
            stride,
            format,
        } = request
        {
            let buffer = data_init.init(id, ());
            let buffer_id = buffer.id().protocol_id();
            let format = match format {
                wayland_server::WEnum::Value(format) => format as u32,
                wayland_server::WEnum::Unknown(raw) => raw,
            };
            let described = Buffer {
                id: buffer_id,
                width,
                height,
                format,
                modifier: 0,
            };
            let shared = fd
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .and_then(|fd| fd.try_clone().ok());
            state.buffers.insert(buffer_id, buffer);
            let mut model = state.model();
            model.buffers.insert(buffer_id, described);
            if let Some(fd) = shared {
                model
                    .shm
                    .insert(buffer_id, ShmBuffer { fd, offset, stride });
            }
            model.requests.push(Request::BufferCreated(described));
        }
    }
}

impl Dispatch<WlBuffer, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        buffer: &WlBuffer,
        request: wl_buffer::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wl_buffer::Request::Destroy = request {
            let id = buffer.id().protocol_id();
            state.buffers.remove(&id);
            let mut model = state.model();
            model.buffers.remove(&id);
            model.shm.remove(&id);
            model.requests.push(Request::BufferDestroyed(id));
        }
    }
}
