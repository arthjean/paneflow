mod feedback;
mod hold;
mod presenter;
#[cfg(test)]
mod test_compositor;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, Once, PoisonError};

use gpui::{App, ImageId, Window, WindowId};
use paneflow_browser_client::BrowserFrame;
use paneflow_browser_control::CompositionState;
use paneflow_browser_proto::TabId;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy};

pub(crate) use presenter::{Placement, Presenter, Sighting, Sink, Stack};

pub(crate) const X11_WINDOW: &str = "the window is an X11 client";
pub(crate) const CPU_PATH: &str = "the page is drawn through the CPU path";
pub(crate) const NO_PREMULTIPLIED: &str =
    "the window's surface offers no premultiplied alpha mode, so the page cannot sit below it";
pub(crate) const BLURRED: &str =
    "the window's background is blurred, and the blur would cover a page below the window";

struct Registered {
    surface: usize,
    window: Option<WindowId>,
    presenter: Arc<Presenter>,
}

static PRESENTERS: Mutex<Vec<Registered>> = Mutex::new(Vec::new());

fn presenters() -> Vec<Arc<Presenter>> {
    PRESENTERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|entry| Arc::clone(&entry.presenter))
        .collect()
}

fn retire_with_its_window(cx: &mut App) {
    static WATCHING: Once = Once::new();
    WATCHING.call_once(|| {
        cx.on_window_closed(|_, closed| {
            let retired: Vec<Registered> = {
                let mut registered = PRESENTERS.lock().unwrap_or_else(PoisonError::into_inner);
                let (retired, kept) = std::mem::take(&mut *registered)
                    .into_iter()
                    .partition(|entry| entry.window == Some(closed));
                *registered = kept;
                retired
            };
            for entry in retired {
                entry.presenter.shutdown();
            }
        })
        .detach();
        cx.on_app_quit(|_| {
            let retired =
                std::mem::take(&mut *PRESENTERS.lock().unwrap_or_else(PoisonError::into_inner));
            for entry in retired {
                entry.presenter.shutdown();
            }
            async {}
        })
        .detach();
    });
}

pub(crate) fn offer(tab: TabId) -> bool {
    presenters().iter().any(|presenter| presenter.offer(tab))
}

fn on_report(image: ImageId, report: gpui_wgpu::external_texture::Report) {
    for presenter in presenters() {
        if let Some(tab) = presenter.tab_for(image) {
            presenter.window_frame(
                tab,
                Sighting {
                    in_scene: report.in_scene,
                    covered: report.covered,
                },
            );
            return;
        }
    }
}

fn install_hook() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        gpui_wgpu::external_texture::set_report_hook(Some(Arc::new(on_report)));
    });
}

struct WindowSink;

impl Sink for WindowSink {
    fn take(&self, tab: TabId) -> Option<BrowserFrame> {
        crate::browser_control::runtime()
            .ok()?
            .client
            .take_frame(tab)
    }

    fn release(&self, tab: TabId, generation: u64, slot: u32) {
        if let Ok(runtime) = crate::browser_control::runtime() {
            runtime.client.release_frame(tab, generation, slot);
        }
    }

    fn to_window(&self, tab: TabId, frame: Option<BrowserFrame>) {
        super::router::to_window(tab, frame);
    }

    fn represent(&self, tab: TabId) {
        super::router::represent(tab);
    }

    fn composed(&self, tab: TabId, state: CompositionState) {
        if let Ok(control) = crate::browser_control::control() {
            control.set_composition(tab, state);
        }
    }

    fn failed(&self, tab: TabId, reason: &str) {
        if let Ok(control) = crate::browser_control::control() {
            control.composition_failed(tab, reason);
        }
    }

    fn gpu_failed(&self, tab: TabId, reason: &str) {
        super::router::gpu_failed(tab, reason.to_string());
    }

    fn hold_pixels(&self, tab: TabId, held: bool) {
        if let Ok(runtime) = crate::browser_control::runtime() {
            runtime.client.hold_pixels(tab, held);
        }
    }
}

pub(crate) fn stacking(
    x11: bool,
    premultiplied: Option<bool>,
    blurred: bool,
) -> Result<Stack, &'static str> {
    if x11 {
        Err(X11_WINDOW)
    } else if premultiplied != Some(true) {
        Err(NO_PREMULTIPLIED)
    } else if blurred {
        Err(BLURRED)
    } else {
        Ok(Stack::Below)
    }
}

#[derive(Default)]
pub(crate) struct WindowBinding {
    window: Option<WindowId>,
    presenter: Option<Arc<Presenter>>,
}

impl WindowBinding {
    pub(crate) fn follow(&mut self, here: WindowId, tab: TabId) -> bool {
        if self.window == Some(here) {
            return false;
        }
        if let Some(previous) = self.presenter.take() {
            previous.detach(tab);
        }
        self.window = Some(here);
        true
    }

    pub(crate) fn bind(&mut self, presenter: Arc<Presenter>) {
        self.presenter = Some(presenter);
    }

    pub(crate) fn presenter(&self) -> Option<&Arc<Presenter>> {
        self.presenter.as_ref()
    }

    pub(crate) fn take(&mut self) -> Option<Arc<Presenter>> {
        self.presenter.take()
    }
}

pub(crate) fn window_stacking(window: &Window) -> Result<Stack, &'static str> {
    let x11 = HasDisplayHandle::display_handle(window).is_ok_and(|handle| {
        matches!(
            handle.as_raw(),
            RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_)
        )
    });
    stacking(
        x11,
        gpui_wgpu::external_texture::window_offers_premultiplied_alpha(),
        crate::window_chrome::linux_backdrop::window_is_blurred(window),
    )
}

pub(crate) fn refusal(
    gpu: bool,
    rounded: bool,
    stack: Result<Stack, &'static str>,
) -> Option<&'static str> {
    match stack {
        Ok(_) => None,
        Err(_) if gpu && !rounded => None,
        Err(reason) => Some(reason),
    }
}

pub(crate) fn composes_below(window: &Window) -> bool {
    let Ok(surface) = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) else {
        return false;
    };
    let RawWindowHandle::Wayland(surface) = surface else {
        return false;
    };
    let key = surface.surface.as_ptr() as usize;
    let registered = PRESENTERS.lock().unwrap_or_else(PoisonError::into_inner);
    registered
        .iter()
        .filter(|entry| entry.surface == key)
        .any(|entry| entry.presenter.composes_below())
}

type WaylandHandles = (
    std::ptr::NonNull<std::ffi::c_void>,
    std::ptr::NonNull<std::ffi::c_void>,
);

pub(crate) fn wayland_handles(
    display: RawDisplayHandle,
    surface: RawWindowHandle,
) -> Result<WaylandHandles, String> {
    match (display, surface) {
        (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) => {
            Ok((display.display, surface.surface))
        }
        (RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_), _) => Err(X11_WINDOW.to_string()),
        _ => Err("the window is not a Wayland client".to_string()),
    }
}

#[cfg(test)]
pub(crate) fn register(surface: usize, presenter: &Arc<Presenter>) {
    install_hook();
    PRESENTERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Registered {
            surface,
            window: None,
            presenter: Arc::clone(presenter),
        });
}

pub(crate) fn for_window(window: &Window, cx: &mut App) -> Result<Arc<Presenter>, String> {
    let display = HasDisplayHandle::display_handle(window)
        .map_err(|error| format!("the window has no display handle: {error}"))?
        .as_raw();
    let surface = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("the window has no surface handle: {error}"))?
        .as_raw();
    let (display, surface) = wayland_handles(display, surface)?;
    let key = surface.as_ptr() as usize;
    {
        let registered = PRESENTERS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = registered.iter().find(|entry| entry.surface == key) {
            return Ok(Arc::clone(&entry.presenter));
        }
    }
    let backend =
        unsafe { wayland_client::backend::Backend::from_foreign_display(display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let id = unsafe {
        wayland_client::backend::ObjectId::from_ptr(WlSurface::interface(), surface.as_ptr().cast())
    }
    .map_err(|error| format!("the window's surface is not a wl_surface: {error}"))?;
    let parent = WlSurface::from_id(&connection, id)
        .map_err(|error| format!("the window's surface is not a wl_surface: {error}"))?;
    install_hook();
    retire_with_its_window(cx);
    let presenter = Presenter::start(connection, parent, Arc::new(WindowSink))?;
    let replaced: Vec<Registered> = {
        let mut registered = PRESENTERS.lock().unwrap_or_else(PoisonError::into_inner);
        let (replaced, kept) = std::mem::take(&mut *registered)
            .into_iter()
            .partition(|entry| entry.surface == key);
        *registered = kept;
        registered.push(Registered {
            surface: key,
            window: Some(window.window_handle().window_id()),
            presenter: Arc::clone(&presenter),
        });
        replaced
    };
    for entry in replaced {
        entry.presenter.shutdown();
    }
    Ok(presenter)
}
