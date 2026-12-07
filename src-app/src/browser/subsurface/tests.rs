use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_browser_client::{BrowserFrame, FrameContent, GpuPool, SharedSurface};
use paneflow_browser_control::CompositionState;
use paneflow_browser_proto::surface::View;
use paneflow_browser_proto::{PlaneLayout, TabId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_compositor::{self, WlCompositor};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use super::presenter::{Capability, Placement, Presenter, Sighting, Sink, Stack};
use super::test_compositor::{Compositor, Config, DEADLINE, Model, Request};
use crate::browser::gpu_frames::GpuFrames;

const ARGB: u32 = u32::from_le_bytes(*b"AR24");
const TILED: u64 = 0x0300_0000_0060_6014;
const LINEAR: u64 = 0;
const TAB: TabId = TabId(7);
const ABOVE: &str = "the test window keeps the page above it";

#[derive(Default)]
struct TestSink {
    frames: Mutex<HashMap<TabId, VecDeque<BrowserFrame>>>,
    released: Mutex<Vec<(u64, u32)>>,
    to_window: AtomicUsize,
    given: AtomicUsize,
    asked: AtomicUsize,
    composed: Mutex<Vec<CompositionState>>,
    failed: Mutex<Vec<String>>,
    gpu_failed: Mutex<Vec<String>>,
    held: Mutex<HashMap<TabId, bool>>,
    window_frames: Mutex<Vec<BrowserFrame>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sink for TestSink {
    fn take(&self, tab: TabId) -> Option<BrowserFrame> {
        locked(&self.frames).get_mut(&tab)?.pop_front()
    }

    fn release(&self, _: TabId, generation: u64, slot: u32) {
        locked(&self.released).push((generation, slot));
    }

    fn to_window(&self, _: TabId, frame: Option<BrowserFrame>) {
        self.to_window.fetch_add(1, Ordering::SeqCst);
        if let Some(frame) = frame {
            self.given.fetch_add(1, Ordering::SeqCst);
            locked(&self.window_frames).push(frame);
        }
    }

    fn hold_pixels(&self, tab: TabId, held: bool) {
        locked(&self.held).insert(tab, held);
    }

    fn represent(&self, _: TabId) {
        self.asked.fetch_add(1, Ordering::SeqCst);
    }

    fn composed(&self, _: TabId, state: CompositionState) {
        locked(&self.composed).push(state);
    }

    fn failed(&self, _: TabId, reason: &str) {
        locked(&self.failed).push(reason.to_string());
    }

    fn gpu_failed(&self, _: TabId, reason: &str) {
        locked(&self.gpu_failed).push(reason.to_string());
    }
}

impl TestSink {
    fn released(&self) -> Vec<(u64, u32)> {
        let mut released = locked(&self.released).clone();
        released.sort_unstable();
        released
    }

    fn last_composed(&self) -> Option<CompositionState> {
        locked(&self.composed).last().cloned()
    }
}

struct WindowState;

impl Dispatch<WlRegistry, GlobalListContents> for WindowState {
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

impl Dispatch<WlCompositor, ()> for WindowState {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSurface, ()> for WindowState {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

struct Harness {
    compositor: Compositor,
    connection: Connection,
    _queue: EventQueue<WindowState>,
    parent: WlSurface,
    sink: Arc<TestSink>,
    presenter: Option<Arc<Presenter>>,
    frames: Arc<Mutex<GpuFrames>>,
    sequence: u64,
    stack: Stack,
}

impl Harness {
    fn new(config: Config) -> Self {
        Self::stacked(config, Stack::Above(ABOVE))
    }

    fn stacked(config: Config, stack: Stack) -> Self {
        let (compositor, socket) = Compositor::start(config);
        let connection = Connection::from_socket(socket).expect("the test client connects");
        let (globals, queue) =
            registry_queue_init::<WindowState>(&connection).expect("the test globals");
        let compositor_global = globals
            .bind::<WlCompositor, _, _>(&queue.handle(), 4..=6, ())
            .expect("a compositor");
        let parent = compositor_global.create_surface(&queue.handle(), ());
        connection.flush().expect("the window surface is sent");
        let sink: Arc<TestSink> = Arc::default();
        let presenter = Presenter::start(
            connection.clone(),
            parent.clone(),
            Arc::clone(&sink) as Arc<dyn Sink>,
        )
        .expect("the presenter starts");
        let frames = Arc::new(Mutex::new(GpuFrames::new()));
        let image = locked(&frames).image().id;
        presenter.attach(TAB, image, Arc::clone(&frames));
        let harness = Self {
            compositor,
            connection,
            _queue: queue,
            parent,
            sink,
            presenter: Some(presenter),
            frames,
            sequence: 0,
            stack,
        };
        harness.wait_for(|presenter| presenter.capability() != Capability::Probing);
        harness.wait_sink("the attached tab asked for its page", |sink| {
            sink.asked.load(Ordering::SeqCst) == 1
        });
        harness
    }

    fn presenter(&self) -> &Arc<Presenter> {
        self.presenter.as_ref().expect("the presenter runs")
    }

    fn parent_id(&self) -> u32 {
        self.parent.id().protocol_id()
    }

    fn wait_for(&self, until: impl Fn(&Presenter) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            if until(self.presenter()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the presenter never reached the expected state");
    }

    fn wait_sink(&self, what: &str, until: impl Fn(&TestSink) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            if until(&self.sink) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the sink never saw {what}");
    }

    fn place(&self, x: i32, y: i32, view: View) {
        self.presenter().place(
            TAB,
            Placement {
                x,
                y,
                view,
                visible: true,
                stack: self.stack,
            },
        );
    }

    fn frame(&mut self, pool: &Arc<GpuPool>, slot: u32) {
        self.sequence += 1;
        locked(&self.sink.frames)
            .entry(TAB)
            .or_default()
            .push_back(BrowserFrame {
                tab: TAB,
                sequence: self.sequence,
                width: pool.width,
                height: pool.height,
                content: FrameContent::Texture {
                    pool: Arc::clone(pool),
                    slot,
                },
            });
        assert!(self.presenter().offer(TAB));
        self.wait_sink("the frame taken", |sink| {
            locked(&sink.frames)
                .get(&TAB)
                .is_none_or(VecDeque::is_empty)
        });
        let sequence = self.sequence;
        self.wait_for(|presenter| presenter.presented() >= sequence);
    }

    fn shared(&mut self, surface: &Arc<SharedSurface>, slot: u32) {
        self.sequence += 1;
        locked(&self.sink.frames)
            .entry(TAB)
            .or_default()
            .push_back(BrowserFrame {
                tab: TAB,
                sequence: self.sequence,
                width: surface.width,
                height: surface.height,
                content: FrameContent::Shared {
                    surface: Arc::clone(surface),
                    slot,
                },
            });
        assert!(self.presenter().offer(TAB));
        self.wait_sink("the frame taken", |sink| {
            locked(&sink.frames)
                .get(&TAB)
                .is_none_or(VecDeque::is_empty)
        });
        let sequence = self.sequence;
        self.wait_for(|presenter| presenter.presented() >= sequence);
    }

    fn window_commit(&self) {
        self.parent.commit();
        self.connection.flush().expect("the window commit is sent");
    }

    fn subsurface(&self) -> u32 {
        let parent = self.parent_id();
        self.compositor.wait("a subsurface of the window", |model| {
            model.requests.iter().any(|request| {
                matches!(request, Request::SubsurfaceCreated { parent: of, .. } if *of == parent)
            })
        });
        self.compositor.read(|model| {
            model
                .requests
                .iter()
                .find_map(|request| match request {
                    Request::SubsurfaceCreated {
                        surface,
                        parent: of,
                    } if *of == parent => Some(*surface),
                    _ => None,
                })
                .expect("a subsurface")
        })
    }

    fn promote(&self) {
        self.presenter().window_frame(
            TAB,
            Sighting {
                in_scene: true,
                covered: false,
            },
        );
        self.window_commit();
    }

    fn shown(&self) -> Option<super::test_compositor::Buffer> {
        let surface = self.subsurface();
        self.compositor.read(|model| model.shown(surface))
    }

    fn wait_shown(
        &self,
        what: &str,
        until: impl Fn(Option<super::test_compositor::Buffer>) -> bool,
    ) {
        let surface = self.subsurface();
        self.compositor
            .wait(what, |model: &Model| until(model.shown(surface)));
    }

    fn buffers_of_size(&self, width: i32, height: i32) -> usize {
        self.compositor.read(|model| {
            model
                .buffers()
                .iter()
                .filter(|buffer| buffer.width == width && buffer.height == height)
                .count()
        })
    }
}

fn pool(generation: u64, (width, height): (u32, u32), modifier: u64) -> Arc<GpuPool> {
    Arc::new(GpuPool {
        tab: TAB,
        generation,
        width,
        height,
        fourcc: ARGB,
        modifier,
        planes: vec![PlaneLayout {
            offset: 0,
            stride: width * 4,
        }],
        slots: (0..3)
            .map(|_| {
                vec![paneflow_browser_client::GpuHandle::Fd(
                    std::fs::File::open("/dev/null")
                        .expect("a descriptor")
                        .into(),
                )]
            })
            .collect(),
    })
}

fn on_screen(harness: &mut Harness, view: View) -> Arc<GpuPool> {
    harness.place(10, 20, view);
    let pool = pool(1, view.pixel_size(), TILED);
    harness.frame(&pool, 0);
    let (width, height) = view.pixel_size();
    harness
        .compositor
        .wait("the pool's three buffers", |model| {
            model
                .buffers()
                .iter()
                .filter(|buffer| buffer.width == width as i32 && buffer.height == height as i32)
                .count()
                == 3
        });
    harness.wait_for(|presenter| {
        presenter
            .pools(TAB)
            .first()
            .is_some_and(|(_, made)| *made == 3)
    });
    harness.promote();
    harness.wait_shown("the page in the subsurface", |shown| shown.is_some());
    pool
}

#[test]
fn a_displayed_tab_gets_a_desynchronized_subsurface_of_the_window_with_an_empty_input_region() {
    let harness = Harness::new(Config::default());
    harness.place(10, 20, View::new(400, 300, 1.0));
    let surface = harness.subsurface();
    harness.compositor.wait("an empty input region", |model| {
        model
            .requests
            .contains(&Request::InputRegionEmpty { surface })
    });
    harness
        .compositor
        .wait("a desynchronized subsurface", |model| {
            model.requests.contains(&Request::Desync)
        });
    harness
        .compositor
        .wait("the page's position requested", |model| {
            model.requests.contains(&Request::Position { x: 10, y: 20 })
        });
    harness.wait_sink("a redraw for the new position", |sink| {
        sink.to_window.load(Ordering::SeqCst) > 0
    });
    harness.window_commit();
    harness.compositor.wait("the page's position", |model| {
        model.position(surface) == Some((10, 20))
    });
}

#[test]
fn each_slot_of_a_pool_becomes_one_dmabuf_buffer_created_once_per_generation() {
    let mut harness = Harness::new(Config::default());
    let view = View::new(400, 300, 1.0);
    let first = on_screen(&mut harness, view);
    let created = harness.compositor.read(|model| model.buffers());
    assert_eq!(created.len(), 3);
    assert!(created.iter().all(|buffer| buffer.format == ARGB
        && buffer.modifier == TILED
        && (buffer.width, buffer.height) == (400, 300)));
    harness.frame(&first, 1);
    harness.frame(&first, 2);
    assert_eq!(
        harness
            .compositor
            .read(|model| model.count(|request| matches!(request, Request::BufferCreated(_)))),
        3
    );

    let resized = View::new(500, 300, 1.0);
    harness.place(10, 20, resized);
    let second = pool(2, resized.pixel_size(), TILED);
    harness.frame(&second, 0);
    harness
        .compositor
        .wait("the new generation's buffers", |model| {
            model.count(
                |request| matches!(request, Request::BufferCreated(buffer) if buffer.width == 500),
            ) == 3
        });
    harness.wait_shown("the resized page", |shown| {
        shown.is_some_and(|buffer| buffer.width == 500)
    });
    harness.compositor.release_unshown();
    harness
        .compositor
        .wait("the old generation destroyed", |model| {
            model.buffers().iter().all(|buffer| buffer.width == 500)
                && model.count(|request| matches!(request, Request::BufferDestroyed(_))) == 3
        });
}

#[test]
fn frames_are_committed_by_the_presenter_thread_and_never_wake_the_window() {
    let mut harness = Harness::new(Config::default());
    let view = View::new(400, 300, 1.0);
    let pool = on_screen(&mut harness, view);
    let woken = harness.sink.to_window.load(Ordering::SeqCst);
    let renders = crate::work_counters::counted_on_this_thread(&crate::work_counters::ROOT_RENDERS);
    let commits = harness.presenter().commits(TAB);
    for slot in [1, 2, 0, 1, 2] {
        let before = harness.shown().map(|buffer| buffer.id);
        harness.compositor.release_unshown();
        harness.frame(&pool, slot);
        harness.wait_shown("the next frame", |shown| {
            shown.is_some_and(|buffer| Some(buffer.id) != before)
        });
    }
    harness.wait_for(|presenter| presenter.commits(TAB) >= commits + 5);
    assert_eq!(harness.sink.to_window.load(Ordering::SeqCst), woken);
    assert_eq!(
        crate::work_counters::counted_on_this_thread(&crate::work_counters::ROOT_RENDERS),
        renders
    );
    let surface = harness.subsurface();
    harness.compositor.wait("six commits of the subsurface", |model| {
        model.count(
            |request| matches!(request, Request::Commit { surface: committed } if *committed == surface),
        ) >= 6
    });
}

#[test]
fn a_slot_returns_to_the_host_only_after_the_compositor_releases_its_buffer() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    harness.frame(&pool, 1);
    harness.wait_shown("slot 1 on screen", |shown| shown.is_some());
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !harness.sink.released().contains(&(1, 0)),
        "slot 0 went back to the host while the compositor held its buffer"
    );
    harness.compositor.release_unshown();
    harness.wait_sink("slot 0 released", |sink| sink.released().contains(&(1, 0)));
    assert!(!harness.sink.released().contains(&(1, 1)));
}

#[test]
fn closing_the_window_destroys_the_subsurface_and_returns_every_slot() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    harness.frame(&pool, 1);
    drop(harness.presenter.take());
    *locked(&harness.frames) = GpuFrames::new();
    harness
        .compositor
        .wait("the subsurface destroyed", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed) && model.buffers().is_empty()
        });
    harness.wait_sink("both slots released", |sink| {
        sink.released().contains(&(1, 0)) && sink.released().contains(&(1, 1))
    });
}

#[test]
fn the_subsurface_sits_on_the_page_in_logical_pixels_while_its_buffer_stays_in_device_pixels() {
    for scale in [1.25_f32, 1.5, 1.75, 2.0] {
        let mut harness = Harness::new(Config::default());
        let view = View::new(401, 299, scale);
        on_screen(&mut harness, view);
        let surface = harness.subsurface();
        let (width, height) = view.pixel_size();
        let shown = harness.shown().expect("a page on screen");
        assert_eq!(
            (shown.width, shown.height),
            (width as i32, height as i32),
            "scale {scale}"
        );
        assert_eq!(
            harness.compositor.read(|model| model.destination(surface)),
            Some((401, 299)),
            "scale {scale}"
        );
        assert_eq!(
            (shown.width, shown.height),
            (
                (401.0 * f64::from(scale)).round() as i32,
                (299.0 * f64::from(scale)).round() as i32
            )
        );
        harness.compositor.wait("the position", |model| {
            model.position(surface) == Some((10, 20))
        });
    }
}

#[test]
fn a_frame_of_the_old_size_is_never_shown_at_the_new_size_destination() {
    let mut harness = Harness::new(Config::default());
    let old = View::new(400, 300, 1.0);
    let pool_old = on_screen(&mut harness, old);
    let surface = harness.subsurface();
    let new = View::new(520, 300, 1.0);
    harness.place(10, 20, new);
    harness.wait_for(|presenter| presenter.preferred(TAB).is_empty());
    let attaches = harness
        .compositor
        .read(|model| model.count(|request| matches!(request, Request::Attach { .. })));
    harness.frame(&pool_old, 1);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        harness
            .compositor
            .read(|model| model.count(|request| matches!(request, Request::Attach { .. }))),
        attaches,
        "an old-size frame was attached after the page grew"
    );
    assert_eq!(
        harness.compositor.read(|model| model.destination(surface)),
        Some((400, 300))
    );
    let pool_new = pool(2, new.pixel_size(), TILED);
    harness.frame(&pool_new, 0);
    harness.wait_shown("the new size", |shown| {
        shown.is_some_and(|buffer| buffer.width == 520)
    });
    assert_eq!(
        harness.compositor.read(|model| model.destination(surface)),
        Some((520, 300))
    );
    assert_eq!(harness.buffers_of_size(520, 300), 3);
}

#[test]
fn a_hidden_tab_or_window_leaves_the_subsurface_empty_and_returns_its_slots() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    harness.presenter().set_window_visible(false);
    harness.wait_shown("no page while the window is hidden", |shown| {
        shown.is_none()
    });
    harness.compositor.release_unshown();
    harness.wait_sink("the shown slot released", |sink| {
        sink.released().contains(&(1, 0))
    });
    harness.presenter().set_window_visible(true);
    harness.frame(&pool, 1);
    harness.promote();
    harness.wait_shown("the page back", |shown| shown.is_some());

    harness.presenter().detach(TAB);
    *locked(&harness.frames) = GpuFrames::new();
    harness
        .compositor
        .wait("the tab's subsurface destroyed", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed)
        });
    harness.compositor.release_unshown();
    harness
        .compositor
        .wait("the tab's subsurface gone", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed) && model.buffers().is_empty()
        });
    harness.wait_sink("every slot back", |sink| sink.released().contains(&(1, 1)));
    assert!(!harness.presenter().offer(TAB));
}

#[test]
fn something_drawn_over_the_page_moves_it_into_the_window_in_the_same_window_frame() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    let surface = harness.subsurface();
    let covered = Sighting {
        in_scene: true,
        covered: true,
    };
    harness.presenter().window_frame(TAB, covered);
    let before_commit = harness.compositor.read(|model| model.shown(surface));
    assert!(
        before_commit.is_some(),
        "the subsurface emptied before the window committed the frame that draws the page"
    );
    harness.window_commit();
    harness.wait_shown("the page left the subsurface", |shown| shown.is_none());
    assert_eq!(
        harness.sink.last_composed(),
        Some(CompositionState::window(super::presenter::COVERED))
    );
    let woken = harness.sink.to_window.load(Ordering::SeqCst);
    harness.compositor.release_unshown();
    harness.frame(&pool, 1);
    harness.wait_sink("the frame handed to the window", |sink| {
        sink.to_window.load(Ordering::SeqCst) > woken
    });
    assert!(harness.shown().is_none());
    harness.promote();
    harness.wait_shown("the page back in the subsurface", |shown| shown.is_some());
    assert_eq!(
        harness.sink.last_composed(),
        Some(CompositionState::above(ABOVE))
    );
}

#[test]
fn a_pool_the_compositor_does_not_list_asks_the_host_for_one_it_lists() {
    let mut harness = Harness::new(Config {
        formats: vec![(ARGB, LINEAR)],
        ..Config::default()
    });
    let view = View::new(400, 300, 1.0);
    harness.place(0, 0, view);
    harness.frame(&pool(1, view.pixel_size(), TILED), 0);
    harness.wait_sink("the host asked for another modifier", |sink| {
        sink.asked.load(Ordering::SeqCst) == 2
    });
    assert_eq!(harness.presenter().preferred(TAB), [LINEAR]);
    harness.promote();
    assert!(!harness.presenter().in_subsurface(TAB));
    assert!(harness.compositor.read(|model| model.buffers().is_empty()));
    let listed = pool(2, view.pixel_size(), LINEAR);
    harness.frame(&listed, 0);
    harness
        .compositor
        .wait("buffers of the listed modifier", |model| {
            model.buffers().len() == 3
                && model
                    .buffers()
                    .iter()
                    .all(|buffer| buffer.modifier == LINEAR)
        });
    harness.wait_for(|presenter| {
        presenter
            .pools(TAB)
            .last()
            .is_some_and(|(_, made)| *made == 3)
    });
    harness.promote();
    harness.wait_shown("the listed pool on screen", |shown| shown.is_some());
}

#[test]
fn a_pool_no_modifier_can_fix_stays_in_the_window_and_says_why() {
    let mut harness = Harness::new(Config {
        formats: vec![(u32::from_le_bytes(*b"XR24"), LINEAR)],
        ..Config::default()
    });
    let view = View::new(400, 300, 1.0);
    harness.place(0, 0, view);
    harness.frame(&pool(1, view.pixel_size(), TILED), 0);
    harness.promote();
    harness.wait_sink("the reason", |sink| {
        sink.last_composed().is_some_and(|state| {
            state
                .reason()
                .is_some_and(|reason| reason.contains("cannot show the page's buffers"))
        })
    });
    assert_eq!(harness.sink.asked.load(Ordering::SeqCst), 1);
    assert!(locked(&harness.sink.gpu_failed).is_empty());
}

#[test]
fn a_compositor_missing_a_protocol_keeps_the_page_in_the_window_and_names_it() {
    for (config, named) in [
        (
            Config {
                subcompositor: false,
                ..Config::default()
            },
            "wl_subcompositor",
        ),
        (
            Config {
                viewporter: false,
                ..Config::default()
            },
            "wp_viewporter",
        ),
        (
            Config {
                dmabuf_version: Some(3),
                ..Config::default()
            },
            "zwp_linux_dmabuf_v1 of version 4",
        ),
    ] {
        let mut harness = Harness::new(config);
        let Capability::Unavailable(reason) = harness.presenter().capability() else {
            panic!("a compositor without {named} was accepted");
        };
        assert!(reason.contains(named), "{reason}");
        let view = View::new(400, 300, 1.0);
        harness.place(0, 0, view);
        let woken = harness.sink.to_window.load(Ordering::SeqCst);
        harness.frame(&pool(1, view.pixel_size(), TILED), 0);
        harness.wait_sink("the frame drawn by the window", |sink| {
            sink.to_window.load(Ordering::SeqCst) > woken
        });
        harness.promote();
        assert!(!harness.presenter().in_subsurface(TAB));
        assert!(
            harness
                .sink
                .last_composed()
                .is_some_and(|state| state.reason().is_some_and(|why| why.contains(named)))
        );
        assert!(locked(&harness.sink.gpu_failed).is_empty());
    }
}

#[test]
fn a_buffer_the_compositor_refuses_moves_the_tab_to_the_window_for_the_session() {
    let mut harness = Harness::new(Config {
        refuse_buffers: true,
        ..Config::default()
    });
    let view = View::new(400, 300, 1.0);
    harness.place(0, 0, view);
    let pool = pool(1, view.pixel_size(), TILED);
    harness.frame(&pool, 0);
    harness.wait_sink("the refusal", |sink| {
        locked(&sink.failed).contains(&super::presenter::REFUSED.to_string())
    });
    harness.promote();
    assert!(!harness.presenter().in_subsurface(TAB));
    let woken = harness.sink.to_window.load(Ordering::SeqCst);
    harness.frame(&pool, 1);
    harness.wait_sink("the next frame drawn by the window", |sink| {
        sink.to_window.load(Ordering::SeqCst) > woken
    });
    assert_eq!(
        harness.sink.last_composed(),
        Some(CompositionState::window(super::presenter::REFUSED))
    );
    assert!(locked(&harness.sink.gpu_failed).is_empty());
}

#[test]
fn a_protocol_error_ends_the_subsurface_and_the_window_keeps_drawing_the_page() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    harness.compositor.post_error();
    harness.wait_sink("the failure", |sink| !locked(&sink.failed).is_empty());
    let deadline = Instant::now() + DEADLINE;
    while harness.presenter().offer(TAB) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !harness.presenter().offer(TAB),
        "the presenter kept the tab"
    );
    assert!(harness.sink.to_window.load(Ordering::SeqCst) > 0);
    assert!(locked(&harness.sink.gpu_failed).is_empty());
    drop(pool);
    drop(harness.presenter.take());
}

#[test]
fn x11_blur_or_no_premultiplied_alpha_keep_cpu_and_rounded_pages_in_the_window() {
    use raw_window_handle::{
        RawDisplayHandle, RawWindowHandle, XlibDisplayHandle, XlibWindowHandle,
    };
    let refused = super::wayland_handles(
        RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0)),
        RawWindowHandle::Xlib(XlibWindowHandle::new(1)),
    );
    assert_eq!(refused.err().as_deref(), Some(super::X11_WINDOW));
    let below = Ok(Stack::Below);
    for (gpu, rounded) in [(true, true), (false, false), (false, true), (true, false)] {
        assert_eq!(super::refusal(gpu, rounded, below), None);
    }
    for reason in [super::NO_PREMULTIPLIED, super::BLURRED] {
        assert_eq!(super::refusal(true, true, Err(reason)), Some(reason));
        assert_eq!(super::refusal(false, false, Err(reason)), Some(reason));
        assert_eq!(super::refusal(true, false, Err(reason)), None);
    }
    assert_eq!(super::stacking(false, Some(true), false), Ok(Stack::Below));
    assert_eq!(
        super::stacking(false, Some(false), false),
        Err(super::NO_PREMULTIPLIED)
    );
    assert_eq!(
        super::stacking(false, None, false),
        Err(super::NO_PREMULTIPLIED)
    );
    assert_eq!(
        super::stacking(false, Some(true), true),
        Err(super::BLURRED)
    );
    for (premultiplied, blurred) in [(None, false), (Some(true), true), (Some(false), false)] {
        assert_eq!(
            super::stacking(true, premultiplied, blurred),
            Err(super::X11_WINDOW)
        );
    }
    assert_eq!(
        super::refusal(false, false, Err(super::X11_WINDOW)),
        Some(super::X11_WINDOW)
    );
}

#[test]
fn a_scene_test_shows_each_window_frame_through_exactly_one_of_the_window_and_the_subsurface() {
    use gpui::{
        AtlasKey, Background, BorderStyle, Bounds, ContentMask, Corners, Edges, Hsla,
        PlatformAtlas, Point, PolychromeSprite, Quad, RenderImageParams, ScaledPixels, Scene, Size,
    };
    use gpui_wgpu::external_texture::occlusion::FramePages;
    let mut harness = Harness::new(Config::default());
    let renderer = gpui_wgpu::WgpuHeadlessRenderer::new().expect("a headless renderer");
    let view = View::new(64, 64, 1.0);
    let pool = on_screen(&mut harness, view);
    super::register(harness.parent_id() as usize, harness.presenter());
    let image = locked(&harness.frames).image().id;
    for slot in 0..3 {
        let texture = renderer
            .device()
            .create_texture(&gpui_wgpu::wgpu::TextureDescriptor {
                label: Some("scene test page"),
                size: gpui_wgpu::wgpu::Extent3d {
                    width: 64,
                    height: 64,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: gpui_wgpu::wgpu::TextureDimension::D2,
                format: gpui_wgpu::wgpu::TextureFormat::Rgba8Unorm,
                usage: gpui_wgpu::wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
        locked(&harness.frames).external().insert_texture(
            crate::browser::gpu_frames::key(pool.generation, slot),
            texture,
        );
    }
    let tile = renderer
        .atlas()
        .get_or_insert_with(
            AtlasKey::Image(RenderImageParams {
                image_id: image,
                frame_index: 0,
            }),
            &mut || panic!("the page was uploaded"),
        )
        .expect("the page imports")
        .expect("a tile");
    let rect = |x: f32, y: f32, edge: f32| Bounds {
        origin: Point {
            x: ScaledPixels(x),
            y: ScaledPixels(y),
        },
        size: Size {
            width: ScaledPixels(edge),
            height: ScaledPixels(edge),
        },
    };
    let scene = |menu: bool| {
        let page = rect(10., 20., 64.);
        let mut scene = Scene::default();
        scene.insert_primitive(PolychromeSprite {
            order: 0,
            pad: 0,
            tile,
            grayscale: false.into(),
            opacity: 1.0,
            bounds: page,
            content_mask: ContentMask { bounds: page },
            corner_radii: Corners::default(),
        });
        if menu {
            let menu = rect(50., 50., 40.);
            scene.insert_primitive(Quad {
                order: 1,
                border_style: BorderStyle::default(),
                bounds: menu,
                content_mask: ContentMask { bounds: menu },
                background: Background::from(Hsla::white()),
                border_color: Hsla::transparent_black(),
                corner_radii: Corners::default(),
                border_widths: Edges::default(),
            });
        }
        scene.finish();
        scene
    };
    let surface = harness.subsurface();
    let mut pages = FramePages::default();
    let mut frames = Vec::new();
    for menu in [false, false, true, true, false, true, false, false] {
        pages.begin(&scene(menu), renderer.atlas());
        let drawn = locked(&harness.frames).external().report().drawn;
        let commits = harness.compositor.read(Model::parent_commits);
        harness.window_commit();
        harness
            .compositor
            .wait("the window frame", |model| model.parent_commits() > commits);
        let composed = harness
            .compositor
            .read(|model| model.shown(surface).is_some());
        frames.push((menu, drawn, composed));
        harness.compositor.release_unshown();
        harness.wait_for(|presenter| presenter.unreleased(TAB) == 0);
    }
    for (index, (menu, drawn, composed)) in frames.iter().enumerate() {
        assert!(
            drawn != composed,
            "window frame {index} (menu {menu}) showed the page {}",
            if *drawn { "twice" } else { "nowhere" }
        );
        assert_eq!(*drawn, *menu, "window frame {index}");
    }
}

const SHM_ARGB: u32 = 0;
const OPAQUE_WHITE: [u8; 4] = [0xff; 4];

fn page_bytes(width: u32, height: u32, slot: u32) -> Vec<u8> {
    (0..width * height)
        .flat_map(|index| {
            if index % 7 == 0 {
                [slot as u8 * 40, 0x20, 0x90, 0xff]
            } else {
                OPAQUE_WHITE
            }
        })
        .collect()
}

fn surface(generation: u64, (width, height): (u32, u32)) -> Arc<SharedSurface> {
    use std::io::Write;
    let fds = (0..3)
        .map(|slot| {
            let mut file = tempfile::tempfile().expect("a slot file");
            file.write_all(&page_bytes(width, height, slot))
                .expect("the slot is written");
            file.into()
        })
        .collect();
    Arc::new(
        SharedSurface::new(TAB, generation, width, height, width * 4, fds)
            .expect("the shared surface maps"),
    )
}

fn below_on_screen(harness: &mut Harness, view: View) -> Arc<SharedSurface> {
    harness.place(10, 20, view);
    let surface = surface(1, view.pixel_size());
    harness.shared(&surface, 0);
    harness.wait_shown("the CPU page below the window", |shown| shown.is_some());
    surface
}

#[test]
fn each_slot_of_a_cpu_surface_becomes_one_wl_shm_buffer_created_once_per_generation() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let view = View::new(40, 30, 1.0);
    let first = below_on_screen(&mut harness, view);
    let created = harness.compositor.read(|model| model.buffers());
    assert_eq!(created.len(), 3);
    assert!(
        created
            .iter()
            .all(|buffer| buffer.format == SHM_ARGB && (buffer.width, buffer.height) == (40, 30))
    );
    assert_eq!(
        harness.compositor.read(|model| model.count(
            |request| matches!(request, Request::ShmPoolCreated { size } if *size == 40 * 30 * 4)
        )),
        3
    );
    harness.compositor.release_unshown();
    harness.shared(&first, 1);
    harness.compositor.release_unshown();
    harness.shared(&first, 2);
    assert_eq!(
        harness
            .compositor
            .read(|model| model.count(|request| matches!(request, Request::BufferCreated(_)))),
        3
    );

    let resized = View::new(50, 30, 1.0);
    harness.place(10, 20, resized);
    let second = surface(2, resized.pixel_size());
    harness.shared(&second, 0);
    harness.wait_shown("the resized page", |shown| {
        shown.is_some_and(|buffer| buffer.width == 50)
    });
    harness.compositor.release_unshown();
    harness
        .compositor
        .wait("the old generation destroyed after its release", |model| {
            model.buffers().iter().all(|buffer| buffer.width == 50)
                && model.count(|request| matches!(request, Request::BufferDestroyed(_))) == 3
        });
}

#[test]
fn cpu_frames_below_the_window_are_committed_by_the_presenter_and_never_reach_the_window() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let surface = below_on_screen(&mut harness, View::new(40, 30, 1.0));
    assert_eq!(
        harness.sink.last_composed(),
        Some(CompositionState::Subsurface)
    );
    assert_eq!(locked(&harness.sink.held).get(&TAB), Some(&true));
    let woken = harness.sink.to_window.load(Ordering::SeqCst);
    let renders = crate::work_counters::counted_on_this_thread(&crate::work_counters::ROOT_RENDERS);
    let commits = harness.presenter().commits(TAB);
    for slot in [1, 2, 0, 1, 2] {
        let before = harness.shown().map(|buffer| buffer.id);
        harness.compositor.release_unshown();
        harness.shared(&surface, slot);
        harness.wait_shown("the next frame below", |shown| {
            shown.is_some_and(|buffer| Some(buffer.id) != before)
        });
    }
    harness.wait_for(|presenter| presenter.commits(TAB) >= commits + 5);
    assert_eq!(harness.sink.to_window.load(Ordering::SeqCst), woken);
    assert_eq!(harness.sink.given.load(Ordering::SeqCst), 0);
    assert_eq!(
        crate::work_counters::counted_on_this_thread(&crate::work_counters::ROOT_RENDERS),
        renders
    );
}

#[test]
fn a_shared_slot_stays_busy_until_the_compositor_releases_its_buffer() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let surface = below_on_screen(&mut harness, View::new(40, 30, 1.0));
    harness.shared(&surface, 1);
    harness.wait_shown("slot 1 on screen", |shown| shown.is_some());
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !harness.sink.released().contains(&(1, 0)),
        "slot 0 went back to the host while the compositor held its buffer"
    );
    harness.compositor.release_unshown();
    harness.wait_sink("slot 0 released", |sink| sink.released().contains(&(1, 0)));
    assert!(!harness.sink.released().contains(&(1, 1)));
}

#[test]
fn a_frame_shown_through_wl_shm_holds_the_bytes_the_window_would_draw() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let view = View::new(40, 30, 1.0);
    let surface = below_on_screen(&mut harness, view);
    for slot in [1, 2] {
        let before = harness.shown().map(|buffer| buffer.id);
        harness.compositor.release_unshown();
        harness.shared(&surface, slot);
        harness.wait_shown("the slot on screen", |shown| {
            shown.is_some_and(|buffer| Some(buffer.id) != before)
        });
        let shown = harness.shown().expect("a page on screen");
        let bytes = harness
            .compositor
            .read(|model| model.shm_bytes(shown.id))
            .expect("the compositor reads the buffer");
        let window = surface.pixels(slot).expect("the window's pixels");
        assert_eq!(bytes, window);
        assert_eq!(bytes, page_bytes(40, 30, slot));
        assert!(bytes.chunks(4).all(|pixel| pixel[3] == 0xff));
    }
}

#[test]
fn a_compositor_without_wl_shm_or_argb_keeps_a_cpu_page_in_the_window_and_says_why() {
    for (formats, named) in [
        (None, super::presenter::NO_SHM),
        (
            Some(vec![wayland_server::protocol::wl_shm::Format::Xrgb8888]),
            super::presenter::NO_ARGB,
        ),
    ] {
        let mut harness = Harness::stacked(
            Config {
                shm_formats: formats,
                ..Config::default()
            },
            Stack::Below,
        );
        let view = View::new(40, 30, 1.0);
        harness.place(0, 0, view);
        let surface = surface(1, view.pixel_size());
        harness.shared(&surface, 0);
        harness.wait_sink("the page drawn by the window", |sink| {
            sink.given.load(Ordering::SeqCst) > 0
        });
        assert!(!harness.presenter().in_subsurface(TAB));
        assert_eq!(
            harness.sink.last_composed(),
            Some(CompositionState::window(named))
        );
        let drawn = locked(&harness.sink.window_frames)
            .last()
            .cloned()
            .expect("a frame for the window");
        assert_eq!(drawn.pixels(), page_bytes(40, 30, 0).as_slice());
        harness.wait_sink("the slot back once copied", |sink| {
            sink.released().contains(&(1, 0))
        });
        assert!(locked(&harness.sink.gpu_failed).is_empty());
        assert!(locked(&harness.sink.failed).is_empty());
        assert!(harness.compositor.read(|model| model.buffers().is_empty()));
    }
}

#[test]
fn a_page_below_the_window_stays_composed_while_paneflow_draws_over_it() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let view = View::new(400, 300, 1.0);
    harness.place(10, 20, view);
    let pool = pool(1, view.pixel_size(), TILED);
    harness.frame(&pool, 0);
    harness.wait_shown("the GPU page below the window", |shown| shown.is_some());
    assert!(
        harness
            .compositor
            .read(|model| model.requests.contains(&Request::PlaceBelow))
    );
    assert!(
        harness
            .compositor
            .read(|model| !model.requests.contains(&Request::Sync))
    );
    let woken = harness.sink.to_window.load(Ordering::SeqCst);
    for covered in [true, true, false, true] {
        harness.presenter().window_frame(
            TAB,
            Sighting {
                in_scene: true,
                covered,
            },
        );
        harness.window_commit();
        assert!(harness.presenter().in_subsurface(TAB));
        assert!(harness.shown().is_some());
    }
    let before = harness.shown().map(|buffer| buffer.id);
    harness.compositor.release_unshown();
    harness.frame(&pool, 1);
    harness.wait_shown("the next frame below", |shown| {
        shown.is_some_and(|buffer| Some(buffer.id) != before)
    });
    assert_eq!(harness.sink.to_window.load(Ordering::SeqCst), woken);
    assert_eq!(
        harness.sink.last_composed(),
        Some(CompositionState::Subsurface)
    );
}

#[test]
fn a_menu_over_a_page_below_the_window_is_the_only_window_pixel_over_the_page() {
    use gpui::{
        AtlasKey, Background, BorderStyle, Bounds, ContentMask, Corners, DevicePixels, Edges, Hsla,
        PlatformAtlas, PlatformHeadlessRenderer, Point, PolychromeSprite, Quad, RenderImageParams,
        ScaledPixels, Scene, Size,
    };
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let mut renderer =
        gpui_wgpu::WgpuHeadlessRenderer::new_transparent().expect("a headless renderer");
    let surface = below_on_screen(&mut harness, View::new(64, 64, 1.0));
    let image = locked(&harness.frames).image().id;
    let tile = renderer
        .atlas()
        .get_or_insert_with(
            AtlasKey::Image(RenderImageParams {
                image_id: image,
                frame_index: 0,
            }),
            &mut || panic!("the page was uploaded"),
        )
        .expect("the page has a tile")
        .expect("a tile");
    let rect = |x: f32, y: f32, edge: f32| Bounds {
        origin: Point {
            x: ScaledPixels(x),
            y: ScaledPixels(y),
        },
        size: Size {
            width: ScaledPixels(edge),
            height: ScaledPixels(edge),
        },
    };
    let quad = |order: u32, bounds: Bounds<ScaledPixels>, color: Hsla| Quad {
        order,
        border_style: BorderStyle::default(),
        bounds,
        content_mask: ContentMask { bounds },
        background: Background::from(color),
        border_color: Hsla::transparent_black(),
        corner_radii: Corners::default(),
        border_widths: Edges::default(),
    };
    let woken = harness.sink.to_window.load(Ordering::SeqCst);
    for menu in [false, true, true, false] {
        let page = rect(10., 20., 64.);
        let mut scene = Scene::default();
        scene.insert_primitive(quad(0, rect(0., 0., 100.), Hsla::blue()));
        scene.insert_primitive(PolychromeSprite {
            order: 1,
            pad: 0,
            tile,
            grayscale: false.into(),
            opacity: 1.0,
            bounds: page,
            content_mask: ContentMask { bounds: page },
            corner_radii: Corners::default(),
        });
        if menu {
            scene.insert_primitive(quad(2, rect(50., 50., 20.), Hsla::white()));
        }
        scene.finish();
        let pixels = renderer
            .render_scene_to_image(
                &scene,
                Size {
                    width: DevicePixels(100),
                    height: DevicePixels(100),
                },
            )
            .expect("the window frame renders");
        assert_eq!(pixels.get_pixel(20, 30).0[3], 0, "the page area was drawn");
        let over = pixels.get_pixel(55, 55).0;
        if menu {
            assert_eq!(over, [255, 255, 255, 255], "the menu over the page");
        } else {
            assert_eq!(over[3], 0, "the page area under no menu");
        }
        assert_eq!(pixels.get_pixel(5, 5).0[3], 255);
        harness.compositor.release_unshown();
        harness.shared(&surface, if menu { 1 } else { 2 });
        harness.window_commit();
        assert!(harness.presenter().in_subsurface(TAB));
        assert!(harness.shown().is_some());
    }
    assert_eq!(harness.sink.to_window.load(Ordering::SeqCst), woken);
    assert_eq!(harness.sink.given.load(Ordering::SeqCst), 0);
}

#[test]
fn a_restored_window_asks_the_host_to_present_each_page_again() {
    let mut above = Harness::new(Config::default());
    on_screen(&mut above, View::new(400, 300, 1.0));
    let mut below = Harness::stacked(Config::default(), Stack::Below);
    below_on_screen(&mut below, View::new(40, 30, 1.0));
    for harness in [&above, &below] {
        let asked = harness.sink.asked.load(Ordering::SeqCst);
        harness.presenter().set_window_visible(false);
        harness.wait_shown("no page while the window is hidden", |shown| {
            shown.is_none()
        });
        assert_eq!(harness.sink.asked.load(Ordering::SeqCst), asked);
        harness.presenter().set_window_visible(true);
        harness.wait_sink("the host asked to present the page again", |sink| {
            sink.asked.load(Ordering::SeqCst) == asked + 1
        });
    }
}

#[test]
fn detaching_a_page_composed_below_the_window_asks_the_host_to_present_it_again() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    below_on_screen(&mut harness, View::new(40, 30, 1.0));
    let asked = harness.sink.asked.load(Ordering::SeqCst);
    harness.presenter().detach(TAB);
    harness.wait_sink("the host asked to present the page again", |sink| {
        sink.asked.load(Ordering::SeqCst) == asked + 1
    });
    assert_eq!(locked(&harness.sink.held).get(&TAB), Some(&false));
}

#[test]
fn a_page_shown_again_before_the_compositor_released_its_buffer_waits_for_a_free_slot() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    let first = harness.shown().expect("slot 0 on screen");
    harness.presenter().window_frame(
        TAB,
        Sighting {
            in_scene: true,
            covered: true,
        },
    );
    harness.window_commit();
    harness.wait_shown("the page left the subsurface", |shown| shown.is_none());
    let asked = harness.sink.asked.load(Ordering::SeqCst);
    harness.promote();
    harness.wait_sink("the host asked for the page in a free slot", |sink| {
        sink.asked.load(Ordering::SeqCst) == asked + 1
    });
    assert!(
        harness.shown().is_none(),
        "the subsurface showed again a buffer the compositor had not released"
    );
    harness.frame(&pool, 1);
    harness.promote();
    harness.wait_shown(
        "the page back in the subsurface from a free slot",
        |shown| shown.is_some_and(|shown| shown.id != first.id),
    );
}

#[test]
fn a_detached_tab_keeps_each_buffer_the_compositor_holds_until_the_compositor_releases_it() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    let first = harness.shown().expect("slot 0 on screen");
    harness.frame(&pool, 1);
    harness.wait_shown("slot 1 on screen", |shown| {
        shown.is_some_and(|shown| shown.id != first.id)
    });
    harness.presenter().detach(TAB);
    *locked(&harness.frames) = GpuFrames::new();
    harness
        .compositor
        .wait("the subsurface destroyed", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed)
        });
    std::thread::sleep(Duration::from_millis(100));
    let destroyed = harness
        .compositor
        .read(|model| model.count(|request| matches!(request, Request::BufferDestroyed(_))));
    assert_eq!(
        destroyed, 1,
        "a buffer the compositor still held was destroyed with its tab"
    );
    assert!(
        harness.sink.released().is_empty(),
        "a slot went back to the host while the compositor held its buffer"
    );
    harness.compositor.release_unshown();
    harness
        .compositor
        .wait("every buffer destroyed", |model| model.buffers().is_empty());
    harness.wait_sink("both shown slots back to the host", |sink| {
        sink.released().contains(&(1, 0)) && sink.released().contains(&(1, 1))
    });
}

#[test]
fn a_buffer_answered_for_a_tab_detached_since_is_destroyed_instead_of_kept() {
    let mut harness = Harness::new(Config {
        defer_created: true,
        ..Config::default()
    });
    let view = View::new(400, 300, 1.0);
    harness.place(10, 20, view);
    let pool = pool(1, view.pixel_size(), TILED);
    harness.frame(&pool, 0);
    harness
        .compositor
        .wait("the first tab's buffer requests", |model| {
            model.deferred() == 3
        });
    harness.presenter().detach(TAB);
    let frames = Arc::new(Mutex::new(GpuFrames::new()));
    let image = locked(&frames).image().id;
    harness.presenter().attach(TAB, image, frames);
    harness.place(10, 20, view);
    harness.frame(&pool, 0);
    harness
        .compositor
        .wait("the second tab's buffer requests", |model| {
            model.deferred() == 6
        });
    harness.compositor.answer_created();
    harness.wait_for(|presenter| {
        presenter
            .pools(TAB)
            .first()
            .is_some_and(|(_, made)| *made == 3)
    });
    harness
        .compositor
        .wait("the first tab's buffers destroyed", |model| {
            model.buffers().len() == 3
        });
}

#[test]
fn a_tab_attached_again_asks_the_host_for_its_page_once_the_compositor_is_known() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let view = View::new(40, 30, 1.0);
    let surface = below_on_screen(&mut harness, view);
    harness.presenter().detach(TAB);
    harness.wait_sink("the detached page asked again", |sink| {
        sink.asked.load(Ordering::SeqCst) == 2
    });
    let frames = Arc::new(Mutex::new(GpuFrames::new()));
    let image = locked(&frames).image().id;
    harness.presenter().attach(TAB, image, frames);
    harness.wait_sink("the attached page asked again", |sink| {
        sink.asked.load(Ordering::SeqCst) == 3
    });
    harness.place(10, 20, view);
    harness.shared(&surface, 1);
    harness.wait_for(|presenter| presenter.in_subsurface(TAB));
}

#[test]
fn a_closing_presenter_returns_held_slots_once_the_compositor_releases_them() {
    let mut harness = Harness::new(Config::default());
    let pool = on_screen(&mut harness, View::new(400, 300, 1.0));
    let first = harness.shown().expect("slot 0 on screen");
    harness.frame(&pool, 1);
    harness.wait_shown("slot 1 on screen", |shown| {
        shown.is_some_and(|shown| shown.id != first.id)
    });
    *locked(&harness.frames) = GpuFrames::new();
    let presenter = harness.presenter.take().expect("the presenter runs");
    let closing = std::thread::spawn(move || drop(presenter));
    harness
        .compositor
        .wait("the subsurface destroyed", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed)
        });
    assert!(
        harness.sink.released().is_empty(),
        "a slot went back to the host before the compositor released its buffer"
    );
    harness.compositor.release_unshown();
    closing.join().expect("the presenter stops");
    harness
        .compositor
        .wait("every buffer destroyed", |model| model.buffers().is_empty());
    assert!(harness.sink.released().contains(&(1, 0)) && harness.sink.released().contains(&(1, 1)));
}

#[test]
fn a_detached_or_closing_cpu_page_keeps_its_shared_slots_until_the_compositor_releases_them() {
    let mut harness = Harness::stacked(Config::default(), Stack::Below);
    let surface = below_on_screen(&mut harness, View::new(40, 30, 1.0));
    let first = harness.shown().expect("slot 0 on screen");
    harness.shared(&surface, 1);
    harness.wait_shown("slot 1 on screen", |shown| {
        shown.is_some_and(|shown| shown.id != first.id)
    });
    harness.presenter().detach(TAB);
    let presenter = harness.presenter.take().expect("the presenter runs");
    let closing = std::thread::spawn(move || drop(presenter));
    harness
        .compositor
        .wait("the subsurface destroyed", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed)
        });
    assert!(
        harness.sink.released().is_empty(),
        "a shared slot went back to the host while the compositor held its buffer"
    );
    harness.compositor.release_unshown();
    closing.join().expect("the presenter stops");
    harness
        .compositor
        .wait("every buffer destroyed", |model| model.buffers().is_empty());
    assert!(harness.sink.released().contains(&(1, 0)) && harness.sink.released().contains(&(1, 1)));
}

#[test]
fn a_page_moved_to_another_window_leaves_the_first_window_and_shows_in_the_new_one() {
    let mut first = Harness::new(Config::default());
    let mut second = Harness::new(Config::default());
    let mut binding = super::WindowBinding::default();
    assert!(binding.follow(gpui::WindowId::from(1), TAB));
    binding.bind(Arc::clone(first.presenter()));
    on_screen(&mut first, View::new(400, 300, 1.0));
    assert!(!binding.follow(gpui::WindowId::from(1), TAB));
    assert!(binding.presenter().is_some());

    assert!(binding.follow(gpui::WindowId::from(2), TAB));
    assert!(binding.presenter().is_none());
    first
        .compositor
        .wait("the first window's subsurface destroyed", |model| {
            model.requests.contains(&Request::SubsurfaceDestroyed)
        });
    first.compositor.release_unshown();
    first
        .compositor
        .wait("the first window's buffers gone", |model| {
            model.buffers().is_empty()
        });
    assert!(!first.presenter().offer(TAB));

    binding.bind(Arc::clone(second.presenter()));
    on_screen(&mut second, View::new(400, 300, 1.0));
    assert!(second.shown().is_some());
}

#[test]
fn a_redraw_of_the_window_a_page_left_keeps_it_in_the_subsurface_of_the_window_showing_it() {
    use gpui::{
        AtlasKey, Bounds, ContentMask, Corners, PlatformAtlas, Point, PolychromeSprite,
        RenderImageParams, ScaledPixels, Scene, Size,
    };
    use gpui_wgpu::external_texture::occlusion::FramePages;
    let mut harness = Harness::new(Config::default());
    let here = gpui_wgpu::WgpuHeadlessRenderer::new().expect("the window showing the page");
    let left = gpui_wgpu::WgpuHeadlessRenderer::new().expect("the window the page left");
    let view = View::new(64, 64, 1.0);
    let pool = on_screen(&mut harness, view);
    super::register(harness.parent_id() as usize, harness.presenter());
    let image = locked(&harness.frames).image().id;
    for slot in 0..3 {
        let texture = here
            .device()
            .create_texture(&gpui_wgpu::wgpu::TextureDescriptor {
                label: Some("probe page"),
                size: gpui_wgpu::wgpu::Extent3d {
                    width: 64,
                    height: 64,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: gpui_wgpu::wgpu::TextureDimension::D2,
                format: gpui_wgpu::wgpu::TextureFormat::Rgba8Unorm,
                usage: gpui_wgpu::wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
        locked(&harness.frames).external().insert_texture(
            crate::browser::gpu_frames::key(pool.generation, slot),
            texture,
        );
    }
    let key = AtlasKey::Image(RenderImageParams {
        image_id: image,
        frame_index: 0,
    });
    let tile_left = left
        .atlas()
        .get_or_insert_with(key.clone(), &mut || panic!("uploaded"))
        .expect("imports")
        .expect("a tile");
    let tile_here = here
        .atlas()
        .get_or_insert_with(key, &mut || panic!("uploaded"))
        .expect("imports")
        .expect("a tile");
    let page = Bounds {
        origin: Point {
            x: ScaledPixels(10.),
            y: ScaledPixels(20.),
        },
        size: Size {
            width: ScaledPixels(64.),
            height: ScaledPixels(64.),
        },
    };
    let with_page = |tile| {
        let mut scene = Scene::default();
        scene.insert_primitive(PolychromeSprite {
            order: 0,
            pad: 0,
            tile,
            grayscale: false.into(),
            opacity: 1.0,
            bounds: page,
            content_mask: ContentMask { bounds: page },
            corner_radii: Corners::default(),
        });
        scene.finish();
        scene
    };
    let mut pages_left = FramePages::default();
    pages_left.begin(&with_page(tile_left), left.atlas());
    let mut pages_here = FramePages::default();
    pages_here.begin(&with_page(tile_here), here.atlas());
    pages_here.begin(&with_page(tile_here), here.atlas());
    harness.wait_for(|presenter| presenter.in_subsurface(TAB));

    let mut empty = Scene::default();
    empty.finish();
    pages_left.begin(&empty, left.atlas());
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        harness.presenter().in_subsurface(TAB),
        "a frame of the window the page left took the page out of the subsurface of the window showing it: {:?}",
        harness.sink.last_composed()
    );
}
