#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::unwrap_in_result,
    clippy::panic
)]

mod common;

use std::time::{Duration, Instant};

use common::{DEADLINE, FixtureServer, Harness};
use paneflow_browser_client::{BrowserFrame, ClientEvent, FrameContent};
use paneflow_browser_proto::surface::View;
use paneflow_browser_proto::{Event, GpuSupport, Reply, TabId};

const BACKGROUND_BGRA: [u8; 4] = [160, 80, 32, 255];

fn gpu_harness() -> Harness {
    let harness = Harness::new();
    harness.client.set_gpu_device(Some([0; 16]));
    harness
}

fn present(harness: &Harness, tab: TabId, view: View, gpu: bool) {
    assert_eq!(
        harness.client.present(tab, Some(view), gpu).wait(DEADLINE),
        Ok(Reply::Done)
    );
}

fn next_frame(
    harness: &Harness,
    tab: TabId,
    what: &str,
    mut done: impl FnMut(&BrowserFrame) -> bool,
) -> BrowserFrame {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(frame) = harness.client.take_frame(tab) {
            if done(&frame) {
                return frame;
            }
            if let FrameContent::Texture { pool, slot } = &frame.content {
                harness.client.release_frame(tab, pool.generation, *slot);
            }
        }
        assert!(Instant::now() < deadline, "never received {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(target_os = "macos"))]
fn assert_slots_are_shared(pool: &paneflow_browser_client::GpuPool) {
    assert!(pool.planes[0].stride >= pool.width * 4);
    for index in 0..pool.slot_count() {
        assert_eq!(pool.slot_fds(index).unwrap().len(), 1);
    }
}

#[cfg(target_os = "macos")]
fn assert_slots_are_shared(pool: &paneflow_browser_client::GpuPool) {
    assert_eq!(
        pool.fourcc,
        u32::from_be_bytes(*b"420f"),
        "GPUI draws only full-range NV12 surfaces"
    );
    assert!(pool.planes[0].stride >= pool.width);
    for index in 0..pool.slot_count() {
        let surface = pool
            .slot_surface(index)
            .expect("every slot carries its IOSurface");
        assert_eq!(surface.surface().width(), pool.width as usize);
        assert_eq!(surface.surface().height(), pool.height as usize);
    }
}

#[cfg(not(target_os = "macos"))]
fn shows_green(_frame: &BrowserFrame) -> bool {
    true
}

#[cfg(target_os = "macos")]
fn shows_green(frame: &BrowserFrame) -> bool {
    use objc2_io_surface::IOSurfaceLockOptions;
    const GREEN_LUMA: i32 = 124;
    let FrameContent::Texture { pool, slot } = &frame.content else {
        return false;
    };
    let Some(handle) = pool.slot_surface(*slot) else {
        return false;
    };
    let surface = handle.surface();
    unsafe { surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
    let base = surface.base_address_of_plane(0).as_ptr().cast::<u8>();
    let stride = surface.bytes_per_row_of_plane(0);
    let luma = unsafe { *base.add(500 * stride + 400) };
    unsafe { surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
    eprintln!("luma {luma} slot {slot} gen {}", pool.generation);
    (i32::from(luma) - GREEN_LUMA).abs() <= 4
}

fn pixel(frame: &BrowserFrame, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * frame.width + x) * 4) as usize;
    frame.pixels()[offset..offset + 4].try_into().unwrap()
}

fn open(harness: &mut Harness, server: &FixtureServer) -> TabId {
    let tab = harness.open("w-gpu", &server.url("/test/surface"));
    harness.wait_loaded(tab, "/test/surface");
    tab
}

fn gpu_support(harness: &Harness) -> GpuSupport {
    let gpu = harness.client.host_info().expect("the host is running").gpu;
    if std::env::var_os("PANEFLOW_EXPECT_GPU_FRAMES").is_some_and(|value| value == "1") {
        assert_eq!(
            gpu,
            GpuSupport::Available,
            "this machine must present through the GPU"
        );
    }
    gpu
}

#[test]
fn a_gpu_tab_receives_textures_from_an_exported_pool_or_reports_why_it_cannot() {
    let server = FixtureServer::start();
    let mut harness = gpu_harness();
    let tab = open(&mut harness, &server);
    present(&harness, tab, View::new(540, 600, 1.0), true);
    match gpu_support(&harness) {
        GpuSupport::Available => {
            let frame = next_frame(&harness, tab, "a GPU texture frame", |frame| {
                matches!(frame.content, FrameContent::Texture { .. })
            });
            let FrameContent::Texture { pool, slot } = &frame.content else {
                unreachable!()
            };
            assert_eq!((pool.width, pool.height), (540, 600));
            assert_eq!(pool.slot_count(), 3);
            assert_eq!(pool.planes.len(), 1);
            assert_slots_are_shared(pool);
            let held = *slot;
            harness.client.release_frame(tab, pool.generation, held);
            harness.evaluate(tab, "document.body.style.background = 'rgb(10, 200, 30)'");
            let again = next_frame(&harness, tab, "a second texture after a release", |frame| {
                matches!(frame.content, FrameContent::Texture { .. }) && shows_green(frame)
            });
            assert!(again.sequence > frame.sequence);
        }
        GpuSupport::Unavailable { reason } => {
            assert!(!reason.is_empty());
            harness.wait_for("the presentation fallback", |event| {
                matches!(
                    event,
                    ClientEvent::Browser(Event::PresentationFallback { tab: t, reason: r })
                        if *t == tab && !r.is_empty()
                )
            });
            next_frame(&harness, tab, "a painted shared memory frame", |frame| {
                frame.width == 540
                    && !frame.pixels().is_empty()
                    && pixel(frame, 400, 500) == BACKGROUND_BGRA
            });
        }
        GpuSupport::NotRequested => panic!("the host ignored the GPU request"),
    }
}

#[test]
fn a_cpu_tab_of_a_gpu_host_reads_its_frames_back_with_the_right_colors() {
    let server = FixtureServer::start();
    let mut harness = gpu_harness();
    let tab = open(&mut harness, &server);
    present(&harness, tab, View::new(540, 600, 1.0), false);
    let frame = next_frame(
        &harness,
        tab,
        "a painted 540 x 600 shared memory frame",
        |frame| {
            frame.width == 540
                && frame.height == 600
                && !frame.pixels().is_empty()
                && pixel(frame, 400, 500) == BACKGROUND_BGRA
        },
    );
    assert_eq!(pixel(&frame, 100, 50), [250, 250, 250, 255]);
}

#[test]
fn switching_a_tab_between_paths_keeps_frames_coming() {
    let server = FixtureServer::start();
    let mut harness = gpu_harness();
    let tab = open(&mut harness, &server);
    present(&harness, tab, View::new(320, 240, 1.0), true);
    if gpu_support(&harness) == GpuSupport::Available {
        next_frame(&harness, tab, "a texture", |frame| {
            matches!(frame.content, FrameContent::Texture { .. })
        });
    }
    present(&harness, tab, View::new(320, 240, 1.0), false);
    next_frame(
        &harness,
        tab,
        "a painted shared memory frame after leaving the GPU path",
        |frame| {
            frame.width == 320
                && !frame.pixels().is_empty()
                && pixel(frame, 300, 200) == BACKGROUND_BGRA
        },
    );
}

#[cfg(unix)]
#[test]
fn a_stalled_host_never_blocks_the_calls_the_window_makes_while_a_tab_presents() {
    let server = FixtureServer::start();
    let mut harness = gpu_harness();
    let tab = open(&mut harness, &server);
    present(&harness, tab, View::new(320, 240, 1.0), true);
    let first = next_frame(&harness, tab, "a first frame", |_| true);
    let pid = harness.client.host_info().expect("the host is running").pid;
    let pid = i32::try_from(pid).unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let calls = &harness.client;
    let returned = std::thread::scope(|scope| {
        let (done, finished) = std::sync::mpsc::channel();
        scope.spawn(move || {
            for round in 0..200u32 {
                let edge = 200 + round % 50;
                drop(calls.present(tab, Some(View::new(edge, edge, 1.0)), round % 2 == 0));
                calls.release_frame(tab, 1, round % 3);
                calls.input(
                    tab,
                    paneflow_browser_proto::surface::Input::MouseMove {
                        x: 10,
                        y: 10,
                        modifiers: paneflow_browser_proto::surface::Modifiers::default(),
                    },
                );
                let _ = calls.take_frame(tab);
                let _ = calls.frame_stats(tab);
            }
            let _ = done.send(());
        });
        let returned = finished.recv_timeout(Duration::from_secs(30));
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
        returned
    });
    assert!(returned.is_ok(), "a window call waited on the stalled host");
    let client = &harness.client;
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(frame) = client.take_frame(tab)
            && frame.sequence > first.sequence
        {
            if let FrameContent::Texture { pool, slot } = &frame.content {
                client.release_frame(tab, pool.generation, *slot);
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the host never painted again after resuming"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
