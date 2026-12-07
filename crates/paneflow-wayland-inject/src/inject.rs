use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use crate::{Gesture, Plan};

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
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

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);

pub fn send(plan: Plan) -> Result<()> {
    let connection =
        Connection::connect_to_env().context("no Wayland compositor (WAYLAND_DISPLAY)")?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&connection).context("the registry did not answer")?;
    let handle = queue.handle();
    let seat: wl_seat::WlSeat = globals
        .bind(&handle, 1..=7, ())
        .context("the compositor offers no wl_seat")?;
    let manager: ZwlrVirtualPointerManagerV1 = globals
        .bind(&handle, 1..=2, ())
        .context("the compositor does not implement zwlr_virtual_pointer_manager_v1")?;
    let pointer = manager.create_virtual_pointer(Some(&seat), &handle, ());
    let start = Instant::now();
    let now = || u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
    let mut state = State;
    let mut flush = |queue: &mut wayland_client::EventQueue<State>| -> Result<()> {
        queue
            .roundtrip(&mut state)
            .context("the compositor closed the connection")?;
        Ok(())
    };

    pointer.motion_absolute(now(), plan.at.0, plan.at.1, plan.extent.0, plan.extent.1);
    pointer.frame();
    flush(&mut queue)?;
    std::thread::sleep(Duration::from_millis(300));

    match plan.gesture {
        Gesture::Finger {
            frames,
            step,
            interval_ms,
        } => {
            for _ in 0..frames {
                pointer.axis_source(AxisSource::Finger);
                pointer.axis(now(), Axis::VerticalScroll, step);
                pointer.frame();
                flush(&mut queue)?;
                std::thread::sleep(Duration::from_millis(interval_ms));
            }
            pointer.axis_source(AxisSource::Finger);
            pointer.axis_stop(now(), Axis::VerticalScroll);
            pointer.frame();
            flush(&mut queue)?;
            println!("sent finger stroke: {frames} frames of {step} px, then axis_stop");
        }
        Gesture::Wheel {
            notches,
            direction,
            interval_ms,
        } => {
            for _ in 0..notches {
                pointer.axis_source(AxisSource::Wheel);
                pointer.axis_discrete(
                    now(),
                    Axis::VerticalScroll,
                    15.0 * f64::from(direction),
                    direction,
                );
                pointer.frame();
                flush(&mut queue)?;
                std::thread::sleep(Duration::from_millis(interval_ms));
            }
            println!("sent {notches} wheel notches (axis_discrete {direction})");
        }
    }
    pointer.destroy();
    flush(&mut queue)?;
    Ok(())
}
