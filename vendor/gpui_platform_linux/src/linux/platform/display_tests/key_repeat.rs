use super::*;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat},
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

struct PointerState;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for PointerState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(PointerState: ignore wl_seat::WlSeat);
delegate_noop!(PointerState: ZwlrVirtualPointerManagerV1);
delegate_noop!(PointerState: ZwlrVirtualPointerV1);

// Gives the seat a pointer for as long as the returned queue's connection is open.
fn add_pointer() -> EventQueue<PointerState> {
    let connection = Connection::connect_to_env().unwrap();
    let (globals, mut queue) = registry_queue_init::<PointerState>(&connection).unwrap();
    let handle = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).unwrap();
    let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&handle, 1..=1, ()).unwrap();
    manager.create_virtual_pointer(Some(&seat), &handle, ());
    queue.roundtrip(&mut PointerState).unwrap();
    queue
}

struct CloseOnKey {
    focus: FocusHandle,
    closed: Option<oneshot::Sender<EventQueue<PointerState>>>,
}

impl Render for CloseOnKey {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, _, window, _| {
                if let Some(closed) = this.closed.take() {
                    // The new seat capabilities make the client replace its keyboard before it
                    // reads the Leave that follows from closing the window.
                    let _ = closed.send(add_pointer());
                    window.remove_window();
                }
            }))
    }
}

// A key that closes its window must not repeat into the window that gets the focus next.
pub(super) async fn check(cx: &mut AsyncApp) {
    let (send, closed) = oneshot::channel();
    let first = open_window(cx, point(px(40.), px(40.)), move |focus| CloseOnKey {
        focus,
        closed: Some(send),
    })
    .await;
    let (events, mut received) = mpsc::unbounded();
    let mut keyboard_cx = cx.clone();
    // Hold the key past Sway's 600 ms repeat delay, so that its release can't end the repeat.
    let held = ["-P", "F8", "-s", "2000", "-p", "F8"];
    let press = send_wayland_keys(first, &held, &mut keyboard_cx);
    let open_next = async {
        let _pointer = closed.await.unwrap();
        let next = open_window(cx, point(px(40.), px(40.)), move |focus| Probe {
            focus,
            events,
            copy: None,
        })
        .await;
        cx.background_executor()
            .timer(Duration::from_millis(1000))
            .await;
        let active = next
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap();
        assert!(active, "the next window has no keyboard focus");
        next
    };
    let (status, next) = futures::join!(press, open_next);
    assert!(status.success());
    while let Ok(event) = received.try_recv() {
        assert!(!matches!(event, Event::Down(..)), "received {event:?}");
    }
    next.update(cx, |_, window, _| window.remove_window())
        .unwrap();
}
