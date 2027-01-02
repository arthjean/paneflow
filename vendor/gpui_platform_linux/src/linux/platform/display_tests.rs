//! Only run by linux-window-tests.sh on a private Xvfb or Sway display.
use super::{LinuxPlatform, display_mode_tests::run_app};
use async_process::Command;
use futures::{
    FutureExt, StreamExt,
    channel::{mpsc, oneshot},
};
use gpui::{
    AsyncApp, ClipboardItem, ClipboardKind, FocusHandle, Image, ImageFormat, MouseButton, Pixels,
    Point, ScrollDelta, ScrollSource, Window, WindowHandle, WindowOptions, WindowVisibility,
    WindowingModes, div, point, prelude::*, px,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

mod compose;
#[cfg(feature = "wayland")]
mod key_repeat;

#[test]
#[ignore = "requires a private display and input devices"]
fn isolated_display_input_and_clipboard() {
    let platform = Rc::new(LinuxPlatform::new(WindowingModes::all()));
    run_app(platform.clone(), move |cx| {
        Box::pin(async move {
            let timeout = cx.background_executor().timer(Duration::from_secs(30));
            futures::select! {
                _ = exercise_display(&platform, cx).fuse() => {},
                _ = timeout.fuse() => panic!("timed out waiting for display events"),
            }
        })
    });
}

async fn exercise_display(platform: &LinuxPlatform, cx: &mut AsyncApp) {
    // Neither --ignored nor the window manager opt-in authorizes global input.
    let compositor = cx.update(|cx| cx.compositor_name());
    let display = match compositor {
        "X11" => "DISPLAY",
        "Wayland" => "WAYLAND_DISPLAY",
        other => panic!("unexpected compositor {other}"),
    };
    assert_eq!(std::env::var("GPUI_TEST_COMPOSITOR").unwrap(), compositor);
    assert_eq!(
        std::env::var("GPUI_TEST_ISOLATED_DISPLAY").unwrap(),
        std::env::var(display).unwrap()
    );

    #[cfg(feature = "wayland")]
    if compositor == "Wayland" {
        check_fractional_scale_destroyed(platform, cx).await;
    }

    let (events, mut received) = mpsc::unbounded();
    let handle = open_window(cx, point(px(40.), px(40.)), move |focus| Probe {
        focus,
        events,
        copy: None,
    })
    .await;
    let image = Image::from_bytes(ImageFormat::PNG, PNG.to_vec());
    let mixed = ClipboardItem {
        entries: vec![image.clone().into(), TEXT.to_owned().into()],
    };
    let text_target = ("UTF8_STRING", TEXT.as_bytes());
    let image_target = ("image/png", PNG);
    for (item, targets) in [
        (ClipboardItem::new_string(TEXT.into()), &[text_target][..]),
        (ClipboardItem::new_image(&image), &[image_target][..]),
        (mixed, &[image_target, text_target][..]),
    ] {
        handle
            .update(cx, |probe, _, _| probe.copy = Some(item))
            .unwrap();
        press_keys(handle, &["F8"], cx).await;
        assert_eq!(received.next().await, Some(Event::Down("f8".into(), false)));
        assert_eq!(received.next().await, Some(Event::Up("f8".into())));
        for &(target, expected) in targets {
            assert_eq!(paste(compositor, target).await, expected);
        }
    }
    if compositor == "X11" {
        check_selection(cx);
        #[cfg(feature = "x11")]
        check_pixels(cx).await;
        #[cfg(feature = "x11")]
        check_input_region(handle, cx);
        check_pointer(handle, &mut received, cx).await;
        #[cfg(feature = "x11")]
        check_xdnd(handle, &mut received, cx).await;
        #[cfg(feature = "x11")]
        check_unreadable_keymap(platform, handle, &mut received, cx).await;
        check_minimize_without_unmapping(cx).await;
    }
    #[cfg(feature = "wayland")]
    if compositor == "Wayland" {
        check_async_read(cx).await;
    }
    handle
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    #[cfg(feature = "wayland")]
    if compositor == "Wayland" {
        // Another open window would take the focus in between, and its Leave ends the repeat.
        key_repeat::check(cx).await;
    }
    compose::check(cx).await;
}

// Destroying a wl_surface leaves its fractional scale object behind in the client and compositor.
#[cfg(feature = "wayland")]
async fn check_fractional_scale_destroyed(platform: &LinuxPlatform, cx: &mut AsyncApp) {
    use wayland_client::Proxy as _;

    let handle = open_window(cx, point(px(40.), px(40.)), |_| {
        CountRenders(Rc::new(Cell::new(0)))
    })
    .await;
    let scales = {
        let connection = platform.connection.borrow();
        let super::DisplayConnection::Wayland(connection) = &*connection else {
            panic!("expected a Wayland connection");
        };
        connection.fractional_scales()
    };
    handle
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    // Sway 1.7, which CI runs on pull requests, doesn't support the protocol.
    let Some(scales) = scales else { return };
    assert_eq!(scales.len(), 1);
    assert!(!scales[0].is_alive());
}

#[cfg(feature = "x11")]
struct Solid;

#[cfg(feature = "x11")]
impl Render for Solid {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        div().size_full().bg(gpui::white())
    }
}

// Presenting can succeed although the server rejects every frame, so read the window back.
#[cfg(feature = "x11")]
async fn check_pixels(cx: &mut AsyncApp) {
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

    let (connection, _) = x11rb::connect(None).unwrap();
    let handle = open_window(cx, point(px(440.), px(40.)), |_| Solid).await;
    let id = x11_window(handle, cx).parse().unwrap();
    loop {
        let image = connection
            .get_image(ImageFormat::Z_PIXMAP, id, 100, 100, 1, 1, !0)
            .unwrap()
            .reply()
            .unwrap();
        if image.data[..3] == [0xff; 3] {
            break;
        }
        let (send, next_frame) = oneshot::channel();
        handle
            .update(cx, |_, window, _| {
                window.on_next_frame(move |_, _| {
                    let _ = send.send(());
                });
            })
            .unwrap();
        next_frame.await.unwrap();
    }
    handle
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[cfg(feature = "x11")]
fn check_input_region(handle: WindowHandle<Probe>, cx: &mut AsyncApp) {
    use x11rb::protocol::shape;

    let (connection, _) = x11rb::connect(None).unwrap();
    let id = x11_window(handle, cx).parse().unwrap();
    let input = || {
        shape::get_rectangles(&connection, id, shape::SK::INPUT)
            .unwrap()
            .reply()
            .unwrap()
            .rectangles
            .into_iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect::<Vec<_>>()
    };
    let original = input();
    handle
        .update(cx, |_, window, _| {
            let rect = gpui::Bounds::new(point(px(12.), px(8.)), gpui::size(px(80.), px(40.)));
            window.set_input_region(Some(&[rect]));
            let device = rect.to_device_pixels(window.scale_factor());
            assert_eq!(
                input(),
                [(
                    device.origin.x.0 as i16,
                    device.origin.y.0 as i16,
                    device.size.width.0 as u16,
                    device.size.height.0 as u16,
                )]
            );
            window.set_input_region(Some(&[]));
            assert!(input().is_empty());
            window.set_input_region(None);
            assert_eq!(input(), original);
        })
        .unwrap();
}

const TEXT: &str = "GPUI\n世界 🦀";
const PNG: &[u8] = include_bytes!("../../../../gpui/examples/image/app-icon.png");

// Ask a second client for the bytes, not GPUI's cached selection.
async fn paste(compositor: &str, target: &str) -> Vec<u8> {
    let output = if compositor == "Wayland" {
        Command::new("wl-paste")
            .args(["--no-newline", "--type", target])
            .output()
            .await
    } else {
        Command::new("xclip")
            .args(["-selection", "clipboard", "-out", "-target", target])
            .output()
            .await
    }
    .unwrap();
    assert!(
        output.status.success(),
        "{target}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

// Resumes the clipboard's owner only after starting the read, which fails if it blocks this thread.
#[cfg(feature = "wayland")]
async fn check_async_read(cx: &mut AsyncApp) {
    let owner = Command::new("wl-copy")
        .args(["--foreground", "from wl-copy"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let signal = |signal| {
        // SAFETY: `kill` takes no pointers, and `owner` hasn't been waited for.
        assert_eq!(unsafe { libc::kill(owner.id() as i32, signal) }, 0);
    };
    let expected = Ok(Some(ClipboardItem::new_string("from wl-copy".into())));
    let read = |cx: &mut AsyncApp| cx.update(|cx| cx.read_clipboard_async(ClipboardKind::Standard));
    while read(cx).await != expected {
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }

    signal(libc::SIGSTOP);
    let pending = read(cx);
    signal(libc::SIGCONT);
    assert_eq!(pending.await, expected);
}

#[derive(Debug, PartialEq)]
enum Event {
    Down(String, bool),
    Up(String),
    Press(Point<i32>),
    Drag(Point<i32>, bool),
    Release(Point<i32>, bool),
    Drop(Vec<PathBuf>),
    Scroll(Point<i32>, ScrollSource, Point<f32>),
    PreciseScroll,
}

// The device pixel nearest a logical position.
fn device_point(position: Point<Pixels>, scale: f32) -> Point<i32> {
    position.map(|v| (v.as_f32() * scale).round() as i32)
}

struct Probe {
    focus: FocusHandle,
    events: mpsc::UnboundedSender<Event>,
    copy: Option<ClipboardItem>,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                // Wayland needs a selection serial from a real input event.
                if let Some(item) = this.copy.take() {
                    cx.write_clipboard(ClipboardKind::Standard, item);
                }
                let _ = this
                    .events
                    .unbounded_send(Event::Down(event.keystroke.key.clone(), event.is_held));
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, _| {
                let _ = this
                    .events
                    .unbounded_send(Event::Up(event.keystroke.key.clone()));
            }))
            .child(drag_target(self.events.clone()))
            .on_drop(cx.listener(|this, dropped: &gpui::ExternalPaths, _, _| {
                let _ = this
                    .events
                    .unbounded_send(Event::Drop(dropped.paths().to_vec()));
            }))
            .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, _| {
                let at = device_point(event.position, window.scale_factor());
                let _ = this.events.unbounded_send(match event.delta {
                    ScrollDelta::Lines(lines) => Event::Scroll(at, event.source, lines),
                    ScrollDelta::Pixels(_) | ScrollDelta::Pages(_) => Event::PreciseScroll,
                });
            }))
    }
}

fn drag_target(events: mpsc::UnboundedSender<Event>) -> impl IntoElement {
    gpui::canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let presses = events.clone();
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, _| {
                if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window)
                {
                    window.capture_pointer(hitbox.id);
                    let at = device_point(event.position, window.scale_factor());
                    let _ = presses.unbounded_send(Event::Press(at));
                }
            });
            let moves = events.clone();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, _| {
                if phase.bubble()
                    && event.pressed_button == Some(MouseButton::Left)
                    && !bounds.contains(&event.position)
                {
                    let _ = moves.unbounded_send(Event::Drag(
                        device_point(event.position, window.scale_factor()),
                        window.captured_hitbox().is_some(),
                    ));
                }
            });
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, _| {
                if phase.bubble() && event.button == MouseButton::Left {
                    let _ = events.unbounded_send(Event::Release(
                        device_point(event.position, window.scale_factor()),
                        window.captured_hitbox().is_some(),
                    ));
                }
            });
        },
    )
    .size(px(96.))
}

async fn open_window<V: Render + 'static>(
    cx: &mut AsyncApp,
    origin: Point<Pixels>,
    build: impl FnOnce(FocusHandle) -> V + 'static,
) -> WindowHandle<V> {
    let (send, ready) = oneshot::channel();
    let options = WindowOptions {
        app_id: Some("gpui-native-test".into()),
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
            origin,
            gpui::size(px(360.), px(240.)),
        ))),
        show: true,
        focus: true,
        ..Default::default()
    };
    let handle = cx
        .open_window(options, move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            // Wait until the compositor has received the first buffer.
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| {
                    let _ = send.send(());
                });
            });
            cx.new(|_| build(focus))
        })
        .await
        .unwrap();
    ready.await.unwrap();
    handle
}

async fn check_pointer(
    handle: WindowHandle<Probe>,
    events: &mut mpsc::UnboundedReceiver<Event>,
    cx: &mut AsyncApp,
) {
    let scale = handle
        .update(cx, |_, window, _| window.scale_factor())
        .unwrap();
    let position = device_point(point(px(64.), px(80.)), scale);
    let end = device_point(point(px(160.), px(120.)), scale);
    let id = x11_window(handle, cx);
    let status = Command::new("xdotool")
        .args([
            "mousemove",
            "--window",
            &id,
            &position.x.to_string(),
            &position.y.to_string(),
        ])
        .args(["mousedown", "1"])
        .args([
            "mousemove",
            "--window",
            &id,
            &end.x.to_string(),
            &end.y.to_string(),
        ])
        .args(["mouseup", "1"])
        .args(["click", "4", "click", "5", "click", "6", "click", "7"])
        .status()
        .await
        .unwrap();
    assert!(status.success());
    assert_eq!(events.next().await, Some(Event::Press(position)));
    assert_eq!(events.next().await, Some(Event::Drag(end, true)));
    assert_eq!(events.next().await, Some(Event::Release(end, true)));
    assert!(
        handle
            .update(cx, |_, window, _| window.captured_hitbox().is_none())
            .unwrap()
    );
    let lines = super::SCROLL_LINES;
    for delta in [
        point(0., lines),
        point(0., -lines),
        point(lines, 0.),
        point(-lines, 0.),
    ] {
        assert_eq!(
            events.next().await,
            Some(Event::Scroll(end, ScrollSource::Pointer, delta))
        );
    }
}

#[cfg(feature = "x11")]
async fn check_xdnd(
    handle: WindowHandle<Probe>,
    events: &mut mpsc::UnboundedReceiver<Event>,
    cx: &mut AsyncApp,
) {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ClientMessageEvent, ConnectionExt as _, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
        SelectionNotifyEvent,
    };
    use x11rb::wrapper::ConnectionExt as _;

    let (connection, screen) = x11rb::connect(None).unwrap();
    let atoms = crate::linux::XcbAtoms::new(&connection)
        .unwrap()
        .reply()
        .unwrap();
    let window = x11_window(handle, cx).parse().unwrap();
    let root = connection.setup().roots[screen].root;
    // Leave the pointer at the end of check_pointer's drag. The source sent
    // this position before the pointer moved there.
    let scale = handle
        .update(cx, |_, window, _| window.scale_factor())
        .unwrap();
    let at = device_point(point(px(240.), px(140.)), scale);
    let pos = connection
        .translate_coordinates(window, root, at.x as i16, at.y as i16)
        .unwrap()
        .reply()
        .unwrap();
    let packed = (u32::from(pos.dst_x as u16) << 16) | u32::from(pos.dst_y as u16);
    let send = |kind, data: [u32; 5]| {
        let event = ClientMessageEvent::new(32, window, kind, data);
        connection
            .send_event(false, window, EventMask::NO_EVENT, event)
            .unwrap();
    };

    // Hold the selection so we can check the position while the data is pending.
    connection
        .set_selection_owner(window, atoms.XdndSelection, x11rb::CURRENT_TIME)
        .unwrap();
    send(atoms.XdndEnter, [window, 5 << 24, atoms.TextUriList, 0, 0]);
    send(
        atoms.XdndPosition,
        [window, 0, packed, 0, atoms.XdndActionCopy],
    );
    connection.flush().unwrap();
    assert_eq!(events.next().await, Some(Event::Drag(at, false)));
    send(atoms.XdndLeave, [window, 0, 0, 0, 0]);
    connection.flush().unwrap();
    // Keep the source connected until GPUI reports the last position on leave.
    assert_eq!(events.next().await, Some(Event::Drag(at, false)));

    // Drop more files than fit in 4 KiB of URIs.
    let paths: Vec<PathBuf> = (0..200)
        .map(|ix| format!("/photos/holiday/IMG_{ix:04}.jpg").into())
        .collect();
    let uri_list: String = paths
        .iter()
        .map(|path| format!("{}\r\n", url::Url::from_file_path(path).unwrap()))
        .collect();
    assert!(uri_list.len() > 4096);
    send(atoms.XdndEnter, [window, 5 << 24, atoms.TextUriList, 0, 0]);
    send(
        atoms.XdndPosition,
        [window, 0, packed, 0, atoms.XdndActionCopy],
    );
    // Answer GPUI's request for the data as the owner of the selection does.
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            atoms.XDND_DATA,
            atoms.TextUriList,
            uri_list.as_bytes(),
        )
        .unwrap();
    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: x11rb::CURRENT_TIME,
        requestor: window,
        selection: atoms.XdndSelection,
        target: atoms.TextUriList,
        property: atoms.XDND_DATA,
    };
    connection
        .send_event(false, window, EventMask::NO_EVENT, notify)
        .unwrap();
    send(atoms.XdndDrop, [window, 0, 0, 0, 0]);
    connection.flush().unwrap();
    let dropped = loop {
        if let Event::Drop(paths) = events.next().await.unwrap() {
            break paths;
        }
    };
    assert_eq!(dropped, paths);
}

// Reading the keymap takes several requests, and it fails if another program changes the keymap in
// between. A keyboard that doesn't exist can't be read either.
#[cfg(feature = "x11")]
async fn check_unreadable_keymap(
    platform: &LinuxPlatform,
    handle: WindowHandle<Probe>,
    events: &mut mpsc::UnboundedReceiver<Event>,
    cx: &mut AsyncApp,
) {
    let replace_keyboard = |id| {
        let connection = platform.connection.borrow();
        let super::DisplayConnection::X11(connection) = &*connection else {
            panic!("expected an X11 connection");
        };
        std::mem::replace(&mut connection.0.borrow_mut().xkb_device_id, id)
    };
    let keyboard = replace_keyboard(127);
    // Loads the keymap of the display again, which notifies GPUI.
    let status = Command::new("setxkbmap")
        .args(["-layout", "us", "-variant", "intl"])
        .status()
        .await
        .unwrap();
    assert!(status.success());
    press_keys(handle, &["F8"], cx).await;
    assert_eq!(events.next().await, Some(Event::Down("f8".into(), false)));
    assert_eq!(events.next().await, Some(Event::Up("f8".into())));
    replace_keyboard(keyboard);
}

struct CountRenders(Rc<Cell<usize>>);

impl Render for CountRenders {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().size_full()
    }
}

// Simulate a compositing window manager that keeps minimized windows mapped.
async fn check_minimize_without_unmapping(cx: &mut AsyncApp) {
    use WindowVisibility::{Hidden, Visible};

    let renders = Rc::new(Cell::new(0));
    let handle = open_window(cx, point(px(440.), px(40.)), {
        let renders = renders.clone();
        move |_| CountRenders(renders)
    })
    .await;
    let id = x11_window(handle, cx);
    let (send, mut changes) = mpsc::unbounded();
    let _subscription = handle
        .update(cx, |_, window, _| {
            window.observe_window_visibility(move |state, _, _| {
                let _ = send.unbounded_send(state);
            })
        })
        .unwrap();

    let set_state = async |args: &[&str]| {
        let status = Command::new("xprop")
            .args(["-id", &id, "-f", "_NET_WM_STATE", "32a"])
            .args(args)
            .status()
            .await
            .unwrap();
        assert!(status.success());
    };
    set_state(&["-set", "_NET_WM_STATE", "_NET_WM_STATE_HIDDEN"]).await;
    assert_eq!(changes.next().await, Some(Hidden));

    let (send, next_frame) = oneshot::channel();
    handle
        .update(cx, |_, window, _| {
            window.on_next_frame(move |window, _| {
                let visibility = window.visibility();
                let before = renders.get();
                window.on_next_frame(move |_, _| {
                    let _ = send.send((visibility, before, renders.get()));
                });
            });
        })
        .unwrap();

    // Remapping sends Expose before the window manager clears the hidden state.
    let status = Command::new("xdotool")
        .args(["windowunmap", "--sync", &id, "windowmap", "--sync", &id])
        .status()
        .await
        .unwrap();
    assert!(status.success());

    // Wait for a later MapNotify on the same connection so GPUI processes
    // the Expose while still hidden. Keep the windows apart so neither is
    // obscured.
    let other = open_window(cx, point(px(440.), px(320.)), |_| gpui::EmptyView).await;
    assert!(changes.try_recv().is_err(), "remapping ended minimization");

    set_state(&["-remove", "_NET_WM_STATE"]).await;
    assert_eq!(changes.next().await, Some(Visible));
    let (visibility, before, after) = next_frame.await.unwrap();
    assert_eq!(visibility, Visible, "received a frame while minimized");
    assert!(after > before, "did not repaint after a hidden Expose");
    for window in [gpui::AnyWindowHandle::from(handle), other.into()] {
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
}

fn x11_window<V: gpui::Render + 'static>(handle: WindowHandle<V>, cx: &mut AsyncApp) -> String {
    handle
        .update(cx, |_, window, _| {
            let RawWindowHandle::Xcb(raw) =
                HasWindowHandle::window_handle(window).unwrap().as_raw()
            else {
                panic!("expected an XCB window");
            };
            raw.window.to_string()
        })
        .unwrap()
}

async fn press_keys<V: gpui::Render + 'static>(
    handle: WindowHandle<V>,
    keys: &[&str],
    cx: &mut AsyncApp,
) {
    let status = if cx.update(|cx| cx.compositor_name() == "Wayland") {
        let args: Vec<_> = keys.iter().flat_map(|key| ["-k", *key]).collect();
        send_wayland_keys(handle, &args, cx).await
    } else {
        Command::new("xdotool")
            .args(["windowfocus", &x11_window(handle, cx), "key"])
            .args(keys)
            .status()
            .await
            .unwrap()
    };
    assert!(status.success());
}

async fn send_wayland_keys<V: gpui::Render + 'static>(
    handle: WindowHandle<V>,
    args: &[&str],
    cx: &mut AsyncApp,
) -> std::process::ExitStatus {
    // A headless seat can have no keyboard until wtype creates one. Its
    // stdin command blocks after uploading the keymap. Close the pipe to
    // send keys only once the compositor has focused our window.
    let mut keyboard = Command::new("wtype")
        .arg("-")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (send, focused) = futures::channel::oneshot::channel();
    let subscription = handle
        .update(cx, |_, window, cx| {
            if window.is_window_active() {
                return None;
            }
            let mut send = Some(send);
            Some(cx.observe_window_activation(window, move |_, window, _| {
                if window.is_window_active()
                    && let Some(send) = send.take()
                {
                    let _ = send.send(());
                }
            }))
        })
        .unwrap();
    if let Some(_subscription) = subscription {
        focused.await.unwrap();
    }
    drop(keyboard.stdin.take());
    keyboard.status().await.unwrap()
}

fn check_selection(cx: &AsyncApp) {
    cx.update(|cx| {
        let text = "héllo\n世界 🦀";
        for item in [
            ClipboardItem::new_string_with_json_metadata(text.into(), vec![3, 4]),
            // Same text, so a stale metadata hash would still match.
            ClipboardItem::new_string(text.into()),
            ClipboardItem::new_string(String::new()),
            ClipboardItem::new_string("replacement".into()),
        ] {
            cx.write_clipboard(ClipboardKind::Standard, item.clone());
            assert_eq!(cx.read_clipboard(ClipboardKind::Standard), Some(item));
        }

        let image = Image::from_bytes(ImageFormat::PNG, PNG.to_vec());
        cx.write_clipboard(
            ClipboardKind::Standard,
            ClipboardItem::new_string("before".into()),
        );
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_image(&image));
        let result = cx
            .read_clipboard(ClipboardKind::Standard)
            .expect("missing clipboard image");
        let [gpui::ClipboardEntry::Image(actual)] = result.entries() else {
            panic!("expected only an image");
        };
        assert_eq!(actual.format, image.format);
        assert!(actual.bytes().starts_with(image.bytes()));
        let after = ClipboardItem::new_string("after".into());
        cx.write_clipboard(ClipboardKind::Standard, after.clone());
        assert_eq!(cx.read_clipboard(ClipboardKind::Standard), Some(after));

        let paths = ["/one file.txt", "/資料/two.txt"];
        let item = ClipboardItem {
            entries: vec![
                gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                    paths.iter().map(std::path::PathBuf::from).collect(),
                )),
                paths.join("\n").into(),
            ],
        };
        cx.write_clipboard(ClipboardKind::Standard, item.clone());
        assert_eq!(cx.read_clipboard(ClipboardKind::Standard), Some(item));
    });
}
