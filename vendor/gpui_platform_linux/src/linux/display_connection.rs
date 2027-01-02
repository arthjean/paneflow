use std::{path::PathBuf, rc::Rc};

use gpui::{
    AnyWindowHandle, ClipboardImagePreferences, ClipboardItem, ClipboardKind, ClipboardReadError,
    CursorStyle, GraphicalEnvironment, HeadlessWindows, PlatformDisplay, PlatformKeyboardLayout,
    PlatformWindow, Task, WindowAppearance, WindowParams, WindowingModes,
};

use super::LinuxKeyboardLayout;
#[cfg(feature = "wayland")]
use super::WaylandConnection;
#[cfg(feature = "x11")]
use super::X11Connection;

/// Returns the display server `environment` selects among the windowed modes in `modes`:
/// Wayland, then X11.
#[cfg_attr(
    not(any(feature = "wayland", feature = "x11")),
    allow(
        unused_variables,
        reason = "no windowed modes without a display backend"
    )
)]
pub(crate) fn select_backend(
    modes: WindowingModes,
    environment: &GraphicalEnvironment,
) -> Option<Backend> {
    let is_set =
        |value: &Option<std::ffi::OsString>| value.as_ref().is_some_and(|value| !value.is_empty());
    #[cfg(feature = "wayland")]
    if modes.contains(WindowingModes::WAYLAND) && is_set(&environment.wayland_display) {
        return Some(Backend::Wayland);
    }
    #[cfg(feature = "x11")]
    if modes.contains(WindowingModes::X11) && is_set(&environment.x11_display) {
        return Some(Backend::X11);
    }
    None
}

/// A display server that [`DisplayConnection`] can connect to.
#[derive(Clone, Copy)]
pub(crate) enum Backend {
    #[cfg(feature = "wayland")]
    Wayland,
    #[cfg(feature = "x11")]
    X11,
}

/// The display server a `LinuxPlatform` is connected to.
///
/// Every connection follows the same lifecycle, so that switching display modes acquires and
/// releases the same things at the same points:
///
/// - **Attach** (`attach` on the Wayland or X11 connection): connect, create the connection's
///   state, then register its event sources on the platform's loop. If a step fails, dropping
///   the partial connection undoes the earlier ones.
/// - **Detach** (drop): the platform refuses to switch while a window is open. A closed window
///   has already released everything bound to the connection, including its GPU objects, so
///   nothing waits. The platform takes the connection out of its `RefCell` before dropping it,
///   because dropping can call back into the platform. Dropping removes the event sources, stops
///   the desktop portal listener, hands the clipboard to a clipboard manager (X11, on a
///   background thread) and closes the connection.
///
/// Nothing tied to a display server outlives its connection. What does, in `LinuxCommon`, is
/// session-independent: the executors, the text system, callbacks and the power listener.
pub(crate) enum DisplayConnection {
    /// No display server: reports no displays and opens windows that show nothing.
    Headless(HeadlessWindows),
    #[cfg(feature = "wayland")]
    Wayland(WaylandConnection),
    #[cfg(feature = "x11")]
    X11(X11Connection),
}

/// Evaluates `$connected` with `$connection` bound to the Wayland or X11 connection, or
/// `$headless` while headless, optionally binding the headless state.
macro_rules! dispatch {
    ($self:expr, $connection:ident => $connected:expr, headless => $headless:expr) => {
        dispatch!($self, $connection => $connected, headless(_) => $headless)
    };
    ($self:expr, $connection:ident => $connected:expr, headless($state:pat) => $headless:expr) => {
        match $self {
            DisplayConnection::Headless($state) => $headless,
            #[cfg(feature = "wayland")]
            DisplayConnection::Wayland($connection) => $connected,
            #[cfg(feature = "x11")]
            DisplayConnection::X11($connection) => $connected,
        }
    };
}

#[cfg_attr(
    not(any(feature = "wayland", feature = "x11")),
    allow(
        unused_variables,
        reason = "only headless mode exists without a display backend"
    )
)]
impl DisplayConnection {
    pub(crate) fn is_headless(&self) -> bool {
        matches!(self, DisplayConnection::Headless(_))
    }

    pub(crate) fn compositor_name(&self) -> &'static str {
        dispatch!(self, connection => connection.compositor_name(), headless => "headless")
    }

    /// Whether a window is open.
    pub(crate) fn has_windows(&self) -> bool {
        dispatch!(self, connection => connection.has_windows(), headless(windows) => !windows.is_empty())
    }

    /// The environment this connection was made in, or `None` while headless.
    pub(crate) fn graphical_environment(&self) -> Option<GraphicalEnvironment> {
        dispatch!(self, connection => Some(connection.graphical_environment()), headless => None)
    }

    pub(crate) fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        dispatch!(
            self,
            connection => connection.keyboard_layout(),
            headless => Box::new(LinuxKeyboardLayout::new("unknown".into()))
        )
    }

    pub(crate) fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        dispatch!(self, connection => connection.displays(), headless => Vec::new())
    }

    pub(crate) fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        dispatch!(
            self,
            connection => connection.primary_display(),
            headless => None
        )
    }

    pub(crate) fn open_window(
        &self,
        handle: AnyWindowHandle,
        params: WindowParams,
        appearance: WindowAppearance,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        dispatch!(
            self,
            connection => connection.open_window(handle, params),
            headless(windows) => Ok(windows.open(params, appearance))
        )
    }

    pub(crate) fn active_window(&self) -> Option<AnyWindowHandle> {
        dispatch!(self, connection => connection.active_window(), headless => None)
    }

    pub(crate) fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        dispatch!(self, connection => connection.window_stack(), headless => None)
    }

    pub(crate) fn set_cursor_style(&self, style: CursorStyle) {
        dispatch!(self, connection => connection.set_cursor_style(style), headless => ())
    }

    pub(crate) fn hide_cursor_until_mouse_moves(&self) {
        dispatch!(self, connection => connection.hide_cursor_until_mouse_moves(), headless => ())
    }

    pub(crate) fn is_cursor_visible(&self) -> bool {
        dispatch!(self, connection => connection.is_cursor_visible(), headless => true)
    }

    pub(crate) fn open_uri(&self, uri: &str) {
        dispatch!(self, connection => connection.open_uri(uri), headless => ())
    }

    pub(crate) fn reveal_path(&self, path: PathBuf) {
        dispatch!(self, connection => connection.reveal_path(path), headless => ())
    }

    pub(crate) fn write_clipboard(&self, kind: ClipboardKind, item: ClipboardItem) {
        dispatch!(self, connection => connection.write_clipboard(kind, item), headless => ())
    }

    pub(crate) fn read_clipboard(
        &self,
        kind: ClipboardKind,
        preferences: &ClipboardImagePreferences,
    ) -> Option<ClipboardItem> {
        dispatch!(self, connection => connection.read_clipboard(kind, preferences), headless => None)
    }

    pub(crate) fn read_clipboard_async(
        &self,
        kind: ClipboardKind,
        preferences: &ClipboardImagePreferences,
    ) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        dispatch!(
            self,
            connection => connection.read_clipboard_async(kind, preferences),
            headless => Task::ready(Ok(None))
        )
    }

    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) fn window_identifier(
        &self,
    ) -> futures::future::BoxFuture<'static, Option<ashpd::WindowIdentifier>> {
        dispatch!(
            self,
            connection => Box::pin(connection.window_identifier()),
            headless => Box::pin(std::future::ready(None))
        )
    }
}
