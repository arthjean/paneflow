use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, ContentMask, Element, GlobalElementId, Hsla, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Styled, Window, canvas, div,
    prelude::FluentBuilder, px,
};

use crate::agent_launcher::TerminalAgent;
use crate::ui_primitives::animation_clock;

use super::SIDEBAR_ROW_LINE_HEIGHT;

pub(super) const FAN_MAX_TILES: usize = 3;
pub(super) const FAN_TILE_WIDTH: f32 = 24.;
pub(super) const FAN_TILE_HEIGHT: f32 = SIDEBAR_ROW_LINE_HEIGHT;
const FAN_BACK_SHRINK: f32 = 0.15;
const FAN_STEP: f32 = 4.;
const FAN_ROW_STEP: f32 = 0.4;

const BOUNCE_PERIOD: Duration = Duration::from_millis(3_000);
const BOUNCE_WAKE_MARGIN: Duration = Duration::from_millis(1);
const BOUNCE_ANTICIPATION_MS: f32 = 80.;
const BOUNCE_ANTICIPATION_SQUASH: f32 = 0.08;
const BOUNCE_STRETCH: f32 = 0.1;
const BOUNCE_WIDEN: f32 = 0.6;

#[derive(Clone, Copy)]
struct Leap {
    flight_ms: f32,
    height: f32,
    impact_ms: f32,
    squash: f32,
}

const BOUNCE_LEAPS: [Leap; 3] = [
    Leap {
        flight_ms: 360.,
        height: 6.,
        impact_ms: 90.,
        squash: 0.1,
    },
    Leap {
        flight_ms: 190.,
        height: 1.6,
        impact_ms: 60.,
        squash: 0.05,
    },
    Leap {
        flight_ms: 100.,
        height: 0.45,
        impact_ms: 40.,
        squash: 0.02,
    },
];

const SHUFFLE_DURATION: Duration = Duration::from_millis(420);
const SHUFFLE_OVERSHOOT: f32 = 1.2;
const SHUFFLE_RISE: f32 = 5.;
const ARRIVAL_SCALE: f32 = 0.6;

const DONE_DOT_SIZE: f32 = 6.;
const DONE_DOT_RING: f32 = 1.5;
const DONE_DOT_OVERHANG: f32 = 2.5;

thread_local! {
    static HOP_DRAWN: Cell<bool> = const { Cell::new(false) };
    static HOP_ALLOWED: Cell<bool> = const { Cell::new(true) };
    static FRAME_WANTED: Cell<bool> = const { Cell::new(false) };
    static SHUFFLES: RefCell<FanShuffles> = RefCell::new(FanShuffles::default());
    static STAGE: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

pub(super) fn begin_sidebar_frame(window_active: bool) {
    HOP_ALLOWED.with(|allowed| allowed.set(window_active));
    STAGE.with(|stage| stage.set(None));
    SHUFFLES.with(|shuffles| shuffles.borrow_mut().begin_frame());
}

pub(super) fn take_frame_wanted() -> bool {
    FRAME_WANTED.with(|wanted| wanted.replace(false))
}

fn want_frame() {
    FRAME_WANTED.with(|wanted| wanted.set(true));
}

fn hops_allowed() -> bool {
    HOP_ALLOWED.with(Cell::get)
}

pub(super) fn take_hop_drawn() -> bool {
    HOP_DRAWN.with(|drawn| drawn.replace(false))
}

fn mark_hop_drawn() {
    HOP_DRAWN.with(|drawn| drawn.set(true));
}

pub(super) fn fan_stage() -> AnyElement {
    div()
        .absolute()
        .size_0()
        .child(
            canvas(
                |_, window, _| STAGE.with(|stage| stage.set(Some(window.content_mask().bounds))),
                |_, _, _, _| {},
            )
            .size_0(),
        )
        .into_any_element()
}

pub(super) struct AboveRowClips {
    child: Option<AnyElement>,
    layer: usize,
}

pub(super) fn above_row_clips(child: impl IntoElement, layer: usize) -> AboveRowClips {
    AboveRowClips {
        child: Some(child.into_any_element()),
        layer,
    }
}

impl Element for AboveRowClips {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout_id = match self.child.as_mut() {
            Some(child) => child.request_layout(window, cx),
            None => window.request_layout(gpui::Style::default(), [], cx),
        };
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) {
        let Some(child) = self.child.take() else {
            return;
        };
        let bounds = STAGE
            .with(Cell::get)
            .unwrap_or_else(|| window.content_mask().bounds);
        window.defer_draw(
            child,
            window.element_offset(),
            self.layer,
            Some(ContentMask { bounds }),
        );
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FanAlert {
    NeedsInput,
    Errored,
    Finished,
}

impl FanAlert {
    pub(super) fn of(state: crate::pane_state::PaneState) -> Option<Self> {
        use crate::pane_state::PaneState;
        match state {
            PaneState::Blocked => Some(Self::NeedsInput),
            PaneState::Error => Some(Self::Errored),
            PaneState::Done => Some(Self::Finished),
            PaneState::Working | PaneState::Idle => None,
        }
    }

    fn selector(self) -> &'static str {
        match self {
            Self::NeedsInput => "sidebar-pane-fan-needs-input-dot",
            Self::Errored => "sidebar-pane-fan-errored-dot",
            Self::Finished => "sidebar-pane-fan-done-dot",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FanPane {
    pub(super) key: u64,
    pub(super) agent: Option<TerminalAgent>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FanSlot {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FanLayout {
    Column,
    Row { width: f32, height: f32 },
}

impl FanLayout {
    fn slots(self, count: usize) -> Vec<FanSlot> {
        match self {
            Self::Column => fan_slots(count),
            Self::Row { width, height } => fan_row_slots(count, width, height),
        }
    }

    fn extent(self, slots: &[FanSlot]) -> gpui::Size<f32> {
        match self {
            Self::Column => gpui::size(FAN_TILE_WIDTH, FAN_TILE_HEIGHT),
            Self::Row { width, height } => gpui::size(
                slots
                    .last()
                    .map_or(width, |last| (last.left + last.width).max(width)),
                height,
            ),
        }
    }
}

pub(super) fn fan_row_slots(count: usize, width: f32, height: f32) -> Vec<FanSlot> {
    let last = count.saturating_sub(1).max(1) as f32;
    (0..count)
        .map(|depth| {
            let depth = depth as f32;
            let scale = 1. - FAN_BACK_SHRINK * depth / last;
            let (tile_width, tile_height) = (width * scale, height * scale);
            FanSlot {
                left: depth * FAN_ROW_STEP * height + (width - tile_width) / 2.,
                top: (height - tile_height) / 2.,
                width: tile_width,
                height: tile_height,
            }
        })
        .collect()
}

pub(super) fn fan_slots(count: usize) -> Vec<FanSlot> {
    let last = count.saturating_sub(1).max(1) as f32;
    let lowered = count.saturating_sub(1) as f32 * FAN_STEP / 2.;
    (0..count)
        .map(|depth| {
            let depth = depth as f32;
            let scale = 1. - FAN_BACK_SHRINK * depth / last;
            let even = |side: f32| (side * scale / 2.).round() * 2.;
            let (width, height) = (even(FAN_TILE_WIDTH), even(FAN_TILE_HEIGHT));
            FanSlot {
                left: (FAN_TILE_WIDTH - width) / 2.,
                top: (FAN_TILE_HEIGHT - height) / 2. + lowered - depth * FAN_STEP,
                width,
                height,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bounce {
    pub(super) lift: f32,
    pub(super) squash: f32,
}

impl Bounce {
    pub(super) const REST: Self = Self {
        lift: 0.,
        squash: 0.,
    };

    pub(super) fn stretch(self) -> gpui::Size<f32> {
        gpui::size(1. + BOUNCE_WIDEN * self.squash, 1. - self.squash)
    }
}

fn into_bounce_ms(elapsed: Duration) -> f32 {
    (elapsed.as_nanos() % BOUNCE_PERIOD.as_nanos()) as f32 / 1e6
}

pub(super) fn bounce_length_ms() -> f32 {
    BOUNCE_ANTICIPATION_MS
        + BOUNCE_LEAPS
            .iter()
            .map(|leap| leap.flight_ms + leap.impact_ms)
            .sum::<f32>()
}

pub(super) fn bouncing(elapsed: Duration) -> bool {
    into_bounce_ms(elapsed) < bounce_length_ms()
}

pub(super) fn bounce_at(elapsed: Duration) -> Bounce {
    let half_wave = |progress: f32| (std::f32::consts::PI * progress).sin();
    let mut at = into_bounce_ms(elapsed);
    if at < BOUNCE_ANTICIPATION_MS {
        return Bounce {
            lift: 0.,
            squash: BOUNCE_ANTICIPATION_SQUASH * half_wave(at / BOUNCE_ANTICIPATION_MS),
        };
    }
    at -= BOUNCE_ANTICIPATION_MS;
    let first_height = BOUNCE_LEAPS[0].height;
    for leap in BOUNCE_LEAPS {
        if at < leap.flight_ms {
            let progress = at / leap.flight_ms;
            let speed = (1. - 2. * progress).abs();
            return Bounce {
                lift: leap.height * 4. * progress * (1. - progress),
                squash: -BOUNCE_STRETCH
                    * (leap.height / first_height)
                    * speed
                    * half_wave(progress).sqrt(),
            };
        }
        at -= leap.flight_ms;
        if at < leap.impact_ms {
            return Bounce {
                lift: 0.,
                squash: leap.squash * half_wave(at / leap.impact_ms),
            };
        }
        at -= leap.impact_ms;
    }
    Bounce::REST
}

pub(super) fn until_next_hop_frame(elapsed: Duration) -> Duration {
    let into = elapsed.as_nanos() % BOUNCE_PERIOD.as_nanos();
    Duration::from_nanos(u64::try_from(BOUNCE_PERIOD.as_nanos() - into).unwrap_or(u64::MAX))
        + BOUNCE_WAKE_MARGIN
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CardPose {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) opacity: f32,
}

impl CardPose {
    fn settled(slot: FanSlot) -> Self {
        Self {
            left: slot.left,
            top: slot.top,
            width: slot.width,
            height: slot.height,
            opacity: 1.,
        }
    }

    fn arriving(self) -> Self {
        let width = self.width * ARRIVAL_SCALE;
        let height = self.height * ARRIVAL_SCALE;
        Self {
            left: self.left + (self.width - width) / 2.,
            top: self.top + (self.height - height) / 2.,
            width,
            height,
            opacity: 0.,
        }
    }

    fn toward(self, target: Self, travel: f32, fade: f32) -> Self {
        let mix = |from: f32, to: f32, at: f32| from + (to - from) * at;
        Self {
            left: mix(self.left, target.left, travel),
            top: mix(self.top, target.top, travel),
            width: mix(self.width, target.width, travel).max(0.),
            height: mix(self.height, target.height, travel).max(0.),
            opacity: mix(self.opacity, target.opacity, fade).clamp(0., 1.),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ShownCard {
    pub(super) pose: CardPose,
    pub(super) rise: f32,
}

fn ease_out_back(progress: f32) -> f32 {
    let lead = progress - 1.;
    1. + (SHUFFLE_OVERSHOOT + 1.) * lead.powi(3) + SHUFFLE_OVERSHOOT * lead.powi(2)
}

fn ease_out_cubic(progress: f32) -> f32 {
    1. - (1. - progress).powi(3)
}

#[derive(Clone, Debug)]
struct FanShuffle {
    target: Vec<(u64, CardPose)>,
    from: HashMap<u64, CardPose>,
    rising: Option<u64>,
    started: Option<Instant>,
}

impl FanShuffle {
    fn settled(target: Vec<(u64, CardPose)>) -> Self {
        Self {
            target,
            from: HashMap::new(),
            rising: None,
            started: None,
        }
    }

    fn progress(&self, now: Instant) -> Option<f32> {
        let started = self.started?;
        let elapsed = now.saturating_duration_since(started);
        (elapsed < SHUFFLE_DURATION).then(|| elapsed.as_secs_f32() / SHUFFLE_DURATION.as_secs_f32())
    }

    fn card(&self, key: u64, target: CardPose, now: Instant) -> ShownCard {
        let Some(progress) = self.progress(now) else {
            return ShownCard {
                pose: target,
                rise: 0.,
            };
        };
        let from = self
            .from
            .get(&key)
            .copied()
            .unwrap_or_else(|| target.arriving());
        let rise = if self.rising == Some(key) {
            SHUFFLE_RISE * (std::f32::consts::PI * progress).sin()
        } else {
            0.
        };
        ShownCard {
            pose: from.toward(target, ease_out_back(progress), ease_out_cubic(progress)),
            rise,
        }
    }

    fn shown(&self, key: u64, now: Instant) -> Option<CardPose> {
        let target = self.target.iter().find(|(card, _)| *card == key)?.1;
        let card = self.card(key, target, now);
        Some(CardPose {
            top: card.pose.top - card.rise,
            ..card.pose
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct FanShuffles {
    current: HashMap<u64, FanShuffle>,
    previous: HashMap<u64, FanShuffle>,
}

impl FanShuffles {
    fn begin_frame(&mut self) {
        self.previous = std::mem::take(&mut self.current);
    }

    pub(super) fn step(
        &mut self,
        fan: u64,
        target: Vec<(u64, CardPose)>,
        now: Instant,
        animate: bool,
    ) -> (Vec<ShownCard>, bool) {
        let shuffle = match self.previous.remove(&fan) {
            Some(last) if last.target == target => last,
            Some(last) if animate => {
                let from = last
                    .target
                    .iter()
                    .filter_map(|(key, _)| Some((*key, last.shown(*key, now)?)))
                    .collect();
                let front = target.first().map(|(key, _)| *key);
                let rising =
                    front.filter(|key| last.target.first().map(|(was, _)| was) != Some(key));
                FanShuffle {
                    target,
                    from,
                    rising,
                    started: Some(now),
                }
            }
            _ => FanShuffle::settled(target),
        };
        let cards = shuffle
            .target
            .iter()
            .map(|(key, pose)| shuffle.card(*key, *pose, now))
            .collect();
        let moving = shuffle.progress(now).is_some();
        self.current.insert(fan, shuffle);
        (cards, moving)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FanStyle {
    pub(super) layout: FanLayout,
    pub(super) light: bool,
    pub(super) needs_input: Hsla,
    pub(super) errored: Hsla,
    pub(super) finished: Hsla,
    pub(super) working: Option<Hsla>,
    pub(super) dot_ring: Hsla,
    pub(super) on_screen: bool,
    pub(super) flagged: bool,
    pub(super) animated: bool,
    pub(super) lifted: bool,
}

impl FanStyle {
    fn dot_color(self, alert: FanAlert) -> Hsla {
        match alert {
            FanAlert::NeedsInput => self.needs_input,
            FanAlert::Errored => self.errored,
            FanAlert::Finished => self.finished,
        }
    }
}

fn fan_layer(lifted: bool) -> usize {
    if lifted {
        super::tab_drag::LIFTED_ROW_LAYER + 1
    } else {
        0
    }
}

pub(super) fn render_pane_fan(
    fan: u64,
    panes: &[FanPane],
    alert: Option<FanAlert>,
    style: FanStyle,
) -> AnyElement {
    let alert = alert.filter(|_| style.flagged);
    let ordered = &panes[..panes.len().min(FAN_MAX_TILES)];
    let slots = style.layout.slots(ordered.len());
    let extent = style.layout.extent(&slots);
    let reduce_motion = crate::ui_primitives::reduce_motion();
    let target = ordered
        .iter()
        .zip(&slots)
        .map(|(pane, slot)| (pane.key, CardPose::settled(*slot)))
        .collect();
    let (cards, moving) = SHUFFLES.with(|shuffles| {
        shuffles
            .borrow_mut()
            .step(fan, target, Instant::now(), !reduce_motion)
    });
    if moving {
        want_frame();
    }
    let animate = style.animated && !reduce_motion && hops_allowed() && !style.on_screen;
    let bounce = if animate && alert.is_some() {
        mark_hop_drawn();
        let elapsed = animation_clock::animation_epoch().elapsed();
        if bouncing(elapsed) {
            want_frame();
        }
        bounce_at(elapsed)
    } else {
        Bounce::REST
    };
    above_row_clips(
        div()
            .relative()
            .flex_none()
            .w(px(extent.width))
            .h(px(extent.height))
            .debug_selector(|| "sidebar-pane-fan".into())
            .children(
                ordered
                    .iter()
                    .zip(cards)
                    .enumerate()
                    .rev()
                    .map(|(depth, (pane, card))| {
                        let dot = (depth == 0).then(|| status_dot(alert, style)).flatten();
                        fan_tile(depth, *pane, card, bounce, dot, style)
                    }),
            ),
        fan_layer(style.lifted),
    )
    .into_any_element()
}

type StatusDot = (&'static str, Hsla);

fn status_dot(alert: Option<FanAlert>, style: FanStyle) -> Option<StatusDot> {
    match alert {
        Some(alert) => Some((alert.selector(), style.dot_color(alert))),
        None => style.working.map(|color| {
            (
                "sidebar-pane-fan-working-dot",
                color.opacity(super::lane::working_pulse()),
            )
        }),
    }
}

fn fan_tile(
    depth: usize,
    pane: FanPane,
    card: ShownCard,
    bounce: Bounce,
    status: Option<StatusDot>,
    style: FanStyle,
) -> AnyElement {
    let stretch = bounce.stretch();
    let pose = card.pose;
    let width = pose.width * stretch.width;
    let height = pose.height * stretch.height;
    let art = crate::pane_group::stretched_badge(
        pane.agent,
        style.light,
        gpui::size(px(width), px(height)),
        stretch,
    );
    let dot = DONE_DOT_SIZE + 2. * DONE_DOT_RING;
    div()
        .absolute()
        .left(px(pose.left + (pose.width - width) / 2.))
        .top(px(pose.top + (pose.height - height)
            - bounce.lift
            - card.rise))
        .w(px(width))
        .h(px(height))
        .debug_selector(move || format!("sidebar-pane-fan-card-{depth}"))
        .when(pose.opacity < 1., |tile| tile.opacity(pose.opacity))
        .flex()
        .items_center()
        .justify_center()
        .child(art)
        .when_some(status, |tile, (selector, color)| {
            tile.child(
                div()
                    .absolute()
                    .top(px(-DONE_DOT_OVERHANG))
                    .right(px(-DONE_DOT_OVERHANG))
                    .size(px(dot))
                    .rounded_full()
                    .bg(style.dot_ring)
                    .flex()
                    .items_center()
                    .justify_center()
                    .debug_selector(move || selector.into())
                    .child(div().size(px(DONE_DOT_SIZE)).rounded_full().bg(color)),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: FanPane = FanPane {
        key: 0,
        agent: None,
    };

    struct Stage(Box<dyn Fn() -> AnyElement>);

    impl gpui::Render for Stage {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            (self.0)()
        }
    }

    fn draw_in_view(
        cx: &mut gpui::TestAppContext,
        build: impl Fn() -> AnyElement + 'static,
    ) -> gpui::VisualTestContext {
        let (_, mut cx) = cx.add_window_view(move |_, _| Stage(Box::new(build)));
        cx.update(|window, cx| window.draw(cx));
        cx
    }

    #[test]
    fn a_row_of_cards_ends_at_the_edge_of_its_last_card() {
        let layout = FanLayout::Row {
            width: 23.,
            height: 18.,
        };
        let width = |count| layout.extent(&layout.slots(count)).width;
        assert_eq!(width(1), 23.);
        assert!((width(2) - (23. + 7.2 - 1.725)).abs() < 0.001);
        assert!((width(3) - (23. + 14.4 - 1.725)).abs() < 0.001);
        let slots = layout.slots(3);
        assert!(slots[0].left < slots[1].left && slots[1].left < slots[2].left);
    }

    #[test]
    fn a_working_tab_wears_the_working_dot_until_an_alert_takes_its_place() {
        let working = FanStyle {
            working: Some(gpui::yellow()),
            ..test_style(false)
        };
        let selector = |alert, style| status_dot(alert, style).map(|(name, _)| name);
        assert_eq!(selector(None, test_style(false)), None);
        assert_eq!(
            selector(None, working),
            Some("sidebar-pane-fan-working-dot")
        );
        assert_eq!(
            selector(Some(FanAlert::Finished), working),
            Some("sidebar-pane-fan-done-dot")
        );
    }

    #[test]
    fn a_lifted_tab_paints_its_icon_above_its_own_card_and_a_resting_one_below_it() {
        assert!(fan_layer(true) > super::super::tab_drag::LIFTED_ROW_LAYER);
        assert!(fan_layer(false) < super::super::tab_drag::LIFTED_ROW_LAYER);
    }

    fn test_style(on_screen: bool) -> FanStyle {
        FanStyle {
            layout: FanLayout::Column,
            light: false,
            needs_input: gpui::yellow(),
            errored: gpui::red(),
            finished: gpui::blue(),
            working: None,
            dot_ring: gpui::black(),
            on_screen,
            flagged: true,
            animated: true,
            lifted: false,
        }
    }

    fn draw_fan_with(
        cx: &mut gpui::TestAppContext,
        panes: Vec<FanPane>,
        alert: Option<FanAlert>,
        style: FanStyle,
        dot: &'static str,
    ) -> (
        Option<gpui::Bounds<gpui::Pixels>>,
        Option<gpui::Bounds<gpui::Pixels>>,
        bool,
    ) {
        take_hop_drawn();
        let mut cx = draw_in_view(cx, move || {
            div()
                .pt(px(8.))
                .child(render_pane_fan(1, &panes, alert, style))
                .into_any_element()
        });
        let cx = &mut cx;
        (
            cx.debug_bounds("sidebar-pane-fan"),
            cx.debug_bounds(dot),
            take_hop_drawn(),
        )
    }

    fn draw_fan(
        cx: &mut gpui::TestAppContext,
        panes: Vec<FanPane>,
        alert: Option<FanAlert>,
    ) -> (
        Option<gpui::Bounds<gpui::Pixels>>,
        Option<gpui::Bounds<gpui::Pixels>>,
        bool,
    ) {
        draw_fan_with(
            cx,
            panes,
            alert,
            test_style(false),
            "sidebar-pane-fan-done-dot",
        )
    }

    #[gpui::test]
    fn a_crowded_tab_stacks_three_cards_in_the_width_of_one_and_the_front_one_wears_the_dot(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let panes: Vec<_> = (0..7).map(|key| FanPane { key, ..PANE }).collect();
        let mut visual = draw_in_view(cx, move || {
            div()
                .pt(px(20.))
                .child(render_pane_fan(
                    1,
                    &panes,
                    Some(FanAlert::Finished),
                    test_style(true),
                ))
                .into_any_element()
        });
        let visual = &mut visual;
        let fan = visual.debug_bounds("sidebar-pane-fan").expect("the fan");
        assert_eq!(fan.size, gpui::size(px(24.), px(20.)));
        let [front, middle, back] = [
            "sidebar-pane-fan-card-0",
            "sidebar-pane-fan-card-1",
            "sidebar-pane-fan-card-2",
        ]
        .map(|card| visual.debug_bounds(card).expect("a card"));
        assert!(visual.debug_bounds("sidebar-pane-fan-card-3").is_none());
        assert!(back.top() < middle.top() && middle.top() < front.top());
        assert!(back.left() > middle.left() && middle.left() > front.left());
        let dot = visual
            .debug_bounds("sidebar-pane-fan-done-dot")
            .expect("the dot");
        assert!(dot.right() > front.right() && dot.top() < front.top());
        assert!(dot.bottom() > front.top());
    }

    #[gpui::test]
    fn a_fan_with_nothing_done_draws_no_dot_and_asks_the_clock_for_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let (fan, dot, hops) = draw_fan(cx, vec![PANE; 2], None);
        assert!(fan.is_some());
        assert!(dot.is_none());
        assert!(!hops);
    }

    #[gpui::test]
    fn with_the_animation_switch_off_an_alerted_tab_keeps_its_dot_and_holds_still(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let still = FanStyle {
            animated: false,
            ..test_style(false)
        };
        let (_, dot, hops) = draw_fan_with(
            cx,
            vec![PANE],
            Some(FanAlert::NeedsInput),
            still,
            "sidebar-pane-fan-needs-input-dot",
        );
        assert!(dot.is_some());
        assert!(!hops);
    }

    #[gpui::test]
    fn with_the_cards_switch_off_an_alerted_pane_wears_no_dot_and_holds_still(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let quiet = FanStyle {
            flagged: false,
            ..test_style(false)
        };
        for (alert, dot) in [
            (FanAlert::NeedsInput, "sidebar-pane-fan-needs-input-dot"),
            (FanAlert::Errored, "sidebar-pane-fan-errored-dot"),
            (FanAlert::Finished, "sidebar-pane-fan-done-dot"),
        ] {
            let (fan, shown, hops) = draw_fan_with(cx, vec![PANE; 2], Some(alert), quiet, dot);
            assert!(fan.is_some(), "the cards still show with {alert:?}");
            assert!(shown.is_none(), "{alert:?} wears no dot");
            assert!(!hops, "{alert:?} does not bounce");
        }
    }

    #[gpui::test]
    fn a_pane_waiting_for_input_or_errored_wears_its_own_dot_and_hops_too(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        for (alert, dot) in [
            (FanAlert::NeedsInput, "sidebar-pane-fan-needs-input-dot"),
            (FanAlert::Errored, "sidebar-pane-fan-errored-dot"),
        ] {
            let (_, shown, hops) =
                draw_fan_with(cx, vec![PANE; 2], Some(alert), test_style(false), dot);
            assert!(shown.is_some(), "{alert:?} wears its dot");
            assert_eq!(hops, !crate::ui_primitives::reduce_motion(), "{alert:?}");
        }
        assert_eq!(
            test_style(false).dot_color(FanAlert::NeedsInput),
            gpui::yellow()
        );
        assert_eq!(test_style(false).dot_color(FanAlert::Errored), gpui::red());
        assert_eq!(
            test_style(false).dot_color(FanAlert::Finished),
            gpui::blue()
        );
    }

    #[gpui::test]
    fn a_tab_on_screen_keeps_the_dot_but_stops_the_hop(cx: &mut gpui::TestAppContext) {
        begin_sidebar_frame(true);
        let (_, dot, hops) = draw_fan_with(
            cx,
            vec![PANE],
            Some(FanAlert::NeedsInput),
            test_style(true),
            "sidebar-pane-fan-needs-input-dot",
        );
        assert!(dot.is_some());
        assert!(!hops);
    }

    #[gpui::test]
    fn an_inactive_window_keeps_the_dot_but_stops_the_hop(cx: &mut gpui::TestAppContext) {
        begin_sidebar_frame(false);
        let (_, dot, hops) = draw_fan(cx, vec![PANE], Some(FanAlert::Finished));
        begin_sidebar_frame(true);
        assert!(dot.is_some());
        assert!(!hops);
    }

    fn fan_of(keys: &[u64]) -> Vec<(u64, CardPose)> {
        keys.iter()
            .copied()
            .zip(fan_slots(keys.len()).into_iter().map(CardPose::settled))
            .collect()
    }

    fn step(
        shuffles: &mut FanShuffles,
        keys: &[u64],
        now: Instant,
        animate: bool,
    ) -> (Vec<ShownCard>, bool) {
        shuffles.begin_frame();
        shuffles.step(7, fan_of(keys), now, animate)
    }

    fn poses(cards: &[ShownCard]) -> Vec<CardPose> {
        cards.iter().map(|card| card.pose).collect()
    }

    #[gpui::test]
    fn a_card_rising_out_of_its_row_is_clipped_by_the_sidebar_list_not_by_the_row(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::rc::Rc;

        let seen: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let draw = |cx: &mut gpui::TestAppContext, staged: bool| {
            begin_sidebar_frame(true);
            let seen = seen.clone();
            draw_in_view(cx, move || {
                let seen = seen.clone();
                let probe = canvas(
                    move |_, window, _| seen.set(Some(window.content_mask().bounds)),
                    |_, _, _, _| {},
                )
                .size(px(10.));
                div()
                    .relative()
                    .mt(px(20.))
                    .h(px(120.))
                    .overflow_hidden()
                    .when(staged, |list| list.child(fan_stage()))
                    .child(
                        div()
                            .mt(px(40.))
                            .h(px(SIDEBAR_ROW_LINE_HEIGHT))
                            .overflow_x_hidden()
                            .child(above_row_clips(probe, 0)),
                    )
                    .into_any_element()
            });
        };

        draw(cx, true);
        let mask = seen.get().expect("the probe was drawn");
        assert_eq!(mask.top(), px(20.), "the list bounds the card, not the row");
        assert_eq!(mask.bottom(), px(140.));

        draw(cx, false);
        let mask = seen.get().expect("the probe was drawn");
        assert_eq!(
            mask.top(),
            px(60.),
            "without a stage the card keeps the clip it is drawn in"
        );
    }

    #[test]
    fn a_fan_seen_for_the_first_time_sits_still_in_its_slots() {
        let mut shuffles = FanShuffles::default();
        let (cards, moving) = step(&mut shuffles, &[1, 2, 3], Instant::now(), true);
        assert!(!moving);
        assert_eq!(
            poses(&cards),
            fan_of(&[1, 2, 3])
                .into_iter()
                .map(|(_, pose)| pose)
                .collect::<Vec<_>>()
        );
        assert!(cards.iter().all(|card| card.rise == 0.));
    }

    #[test]
    fn focusing_another_pane_glides_every_card_from_where_it_was_to_its_new_slot() {
        let mut shuffles = FanShuffles::default();
        let start = Instant::now();
        step(&mut shuffles, &[1, 2, 3], start, true);
        let (cards, moving) = step(&mut shuffles, &[3, 1, 2], start, true);
        assert!(moving);
        let before = fan_of(&[1, 2, 3]);
        let was = |key: u64| {
            before
                .iter()
                .find(|(card, _)| *card == key)
                .map(|(_, pose)| *pose)
        };
        for ((key, _), card) in fan_of(&[3, 1, 2]).iter().zip(&cards) {
            assert_eq!(Some(card.pose), was(*key), "card {key} starts where it was");
        }

        let midway = start + SHUFFLE_DURATION / 2;
        let (cards, moving) = step(&mut shuffles, &[3, 1, 2], midway, true);
        assert!(moving);
        assert!(
            (cards[0].rise - SHUFFLE_RISE).abs() < 1e-3,
            "the newly focused card arcs over the deck on its way to the front"
        );
        assert!(cards[1].rise == 0. && cards[2].rise == 0.);
        assert!(cards[0].pose.top > was(3).map_or(0., |pose| pose.top));

        let (cards, moving) = step(&mut shuffles, &[3, 1, 2], start + SHUFFLE_DURATION, true);
        assert!(!moving, "the clock stops once the cards land");
        assert_eq!(
            poses(&cards),
            fan_of(&[3, 1, 2])
                .into_iter()
                .map(|(_, pose)| pose)
                .collect::<Vec<_>>()
        );
        assert!(cards.iter().all(|card| card.rise == 0.));
    }

    #[test]
    fn reduce_motion_puts_the_cards_in_their_new_slots_at_once() {
        let mut shuffles = FanShuffles::default();
        let start = Instant::now();
        step(&mut shuffles, &[1, 2, 3], start, false);
        let (cards, moving) = step(&mut shuffles, &[2, 1, 3], start, false);
        assert!(!moving);
        assert_eq!(
            poses(&cards),
            fan_of(&[2, 1, 3])
                .into_iter()
                .map(|(_, pose)| pose)
                .collect::<Vec<_>>()
        );
        assert!(cards.iter().all(|card| card.rise == 0.));
    }

    #[test]
    fn a_focus_change_in_mid_flight_starts_from_where_the_cards_are_shown() {
        let mut shuffles = FanShuffles::default();
        let start = Instant::now();
        step(&mut shuffles, &[1, 2, 3], start, true);
        step(&mut shuffles, &[3, 1, 2], start, true);
        let midway = start + SHUFFLE_DURATION / 3;
        let (shown, _) = step(&mut shuffles, &[3, 1, 2], midway, true);
        let (cards, moving) = step(&mut shuffles, &[2, 3, 1], midway, true);
        assert!(moving);
        for (key, at) in [(3, 0), (1, 1), (2, 2)] {
            let now = cards[[2, 3, 1].iter().position(|card| *card == key).unwrap_or(0)];
            let was = shown[at];
            assert!(
                (now.pose.left - was.pose.left).abs() < 1e-4,
                "card {key} does not jump"
            );
            assert!(
                (now.pose.top - now.rise - (was.pose.top - was.rise)).abs() < 1e-4,
                "card {key} keeps its height on screen"
            );
        }
    }

    #[test]
    fn a_new_pane_fades_and_grows_into_the_fan() {
        let mut shuffles = FanShuffles::default();
        let start = Instant::now();
        step(&mut shuffles, &[1], start, true);
        let (cards, _) = step(&mut shuffles, &[1, 2], start, true);
        assert_eq!(cards[1].pose.opacity, 0.);
        assert!(cards[1].pose.width < fan_slots(2)[1].width);
        let (cards, _) = step(&mut shuffles, &[1, 2], start + SHUFFLE_DURATION, true);
        assert_eq!(cards[1].pose, CardPose::settled(fan_slots(2)[1]));
    }

    #[test]
    fn each_card_behind_is_smaller_and_peeks_out_above_a_stack_centered_on_the_line() {
        let shape = |count| {
            fan_slots(count)
                .iter()
                .map(|slot| (slot.left, slot.top, slot.width, slot.height))
                .collect::<Vec<_>>()
        };
        assert_eq!(shape(1), [(0., 0., 24., 20.)]);
        assert_eq!(shape(2), [(0., 2., 24., 20.), (2., -1., 20., 18.)]);
        assert_eq!(
            shape(3),
            [(0., 4., 24., 20.), (1., 1., 22., 18.), (2., -3., 20., 18.)]
        );
    }

    #[test]
    fn a_done_card_crouches_leaps_lands_softly_then_rebounds_lower_and_rests() {
        let ms = |value: f32| Duration::from_secs_f32(value / 1_000.);
        assert_eq!(bounce_at(ms(0.)), Bounce::REST);
        assert!(
            bounce_at(ms(40.)).squash > 0.,
            "it crouches before it leaps"
        );
        let leaps = [(260., 6.), (625., 1.6), (830., 0.45)];
        for (peak, height) in leaps {
            let at = bounce_at(ms(peak));
            assert!((at.lift - height).abs() < 1e-3, "{peak} ms: {at:?}");
        }
        assert!(bounce_at(ms(150.)).squash < 0., "it stretches as it flies");
        let landing = bounce_at(ms(485.));
        assert!(landing.lift == 0. && landing.squash > 0.09, "{landing:?}");
        assert_eq!(bounce_at(ms(bounce_length_ms() + 1.)), Bounce::REST);
        assert_eq!(bounce_at(ms(2_000.)), Bounce::REST);

        let mut previous = bounce_at(ms(0.));
        for tenth in 1..=(bounce_length_ms() as u32 * 10 + 20) {
            let now = bounce_at(ms(tenth as f32 / 10.));
            assert!(
                (now.lift - previous.lift).abs() < 0.08
                    && (now.squash - previous.squash).abs() < 0.01,
                "{} ms jumps from {previous:?} to {now:?}",
                tenth as f32 / 10.
            );
            previous = now;
        }
        assert!(bounce_length_ms() * 3. < BOUNCE_PERIOD.as_millis() as f32);
        assert_eq!(
            until_next_hop_frame(ms(100.)),
            BOUNCE_PERIOD - ms(100.) + BOUNCE_WAKE_MARGIN
        );
    }

    #[test]
    fn a_squashed_card_widens_as_it_flattens_and_narrows_as_it_stretches() {
        let squashed = Bounce {
            lift: 0.,
            squash: 0.1,
        }
        .stretch();
        assert!(squashed.width > 1. && squashed.height < 1.);
        let stretched = Bounce {
            lift: 3.,
            squash: -0.05,
        }
        .stretch();
        assert!(stretched.width < 1. && stretched.height > 1.);
        assert_eq!(Bounce::REST.stretch(), gpui::size(1., 1.));
    }
}
