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

pub(super) const FAN_MAX_TILES: usize = 6;
pub(super) const FAN_TILE_WIDTH: f32 = 24.;
pub(super) const FAN_TILE_HEIGHT: f32 = SIDEBAR_ROW_LINE_HEIGHT;
const FAN_DEPTH_SCALE: f32 = 0.9;
const FAN_FIRST_STEP: f32 = 6.;
const FAN_STEP_DECAY: f32 = 0.85;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FanAlert {
    NeedsInput,
    Errored,
    Finished,
}

impl FanAlert {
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
    pub(super) focused: bool,
    pub(super) alert: Option<FanAlert>,
}

pub(super) fn fan_order(panes: &[FanPane]) -> Vec<FanPane> {
    let mut ordered = panes.to_vec();
    ordered.sort_by_key(|pane| (pane.alert.is_none(), pane.alert, !pane.focused));
    ordered.truncate(FAN_MAX_TILES);
    ordered
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FanSlot {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

pub(super) fn fan_slots(count: usize) -> Vec<FanSlot> {
    let mut slots = Vec::with_capacity(count);
    let mut right = FAN_TILE_WIDTH;
    for depth in 0..count {
        let scale = FAN_DEPTH_SCALE.powi(depth as i32);
        if depth > 0 {
            right += FAN_FIRST_STEP * FAN_STEP_DECAY.powi(depth as i32 - 1);
        }
        let width = FAN_TILE_WIDTH * scale;
        let height = FAN_TILE_HEIGHT * scale;
        slots.push(FanSlot {
            left: right - width,
            top: (SIDEBAR_ROW_LINE_HEIGHT - height) / 2.,
            width,
            height,
        });
    }
    slots
}

pub(super) fn fan_width(count: usize) -> f32 {
    fan_slots(count)
        .iter()
        .map(|slot| slot.left + slot.width)
        .fold(0., f32::max)
        .ceil()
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
    pub(super) compact: bool,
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

pub(super) fn render_pane_fan(fan: u64, panes: &[FanPane], style: FanStyle) -> AnyElement {
    let unflagged: Vec<FanPane>;
    let panes = if style.flagged {
        panes
    } else {
        unflagged = panes
            .iter()
            .map(|pane| FanPane {
                alert: None,
                ..*pane
            })
            .collect();
        &unflagged
    };
    let mut ordered = fan_order(panes);
    if style.compact {
        ordered.truncate(1);
    }
    let slots = fan_slots(ordered.len());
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
    let bounce = if animate && ordered.iter().any(|pane| pane.alert.is_some()) {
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
            .w(px(fan_width(ordered.len())))
            .h(px(SIDEBAR_ROW_LINE_HEIGHT))
            .debug_selector(|| "sidebar-pane-fan".into())
            .children(
                ordered
                    .iter()
                    .zip(cards)
                    .rev()
                    .map(|(pane, card)| fan_tile(*pane, card, bounce, style)),
            ),
        fan_layer(style.lifted),
    )
    .into_any_element()
}

fn status_dot(pane: FanPane, style: FanStyle) -> Option<(&'static str, Hsla)> {
    match pane.alert {
        Some(alert) => Some((alert.selector(), style.dot_color(alert))),
        None => style.working.filter(|_| pane.focused).map(|color| {
            (
                "sidebar-pane-fan-working-dot",
                color.opacity(super::lane::working_pulse()),
            )
        }),
    }
}

fn fan_tile(pane: FanPane, card: ShownCard, bounce: Bounce, style: FanStyle) -> AnyElement {
    let bounce = if pane.alert.is_some() {
        bounce
    } else {
        Bounce::REST
    };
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
        .when(pose.opacity < 1., |tile| tile.opacity(pose.opacity))
        .flex()
        .items_center()
        .justify_center()
        .child(art)
        .when_some(status_dot(pane, style), |tile, (selector, color)| {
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

    fn pane(focused: bool, done: bool) -> FanPane {
        FanPane {
            key: 0,
            agent: None,
            focused,
            alert: done.then_some(FanAlert::Finished),
        }
    }

    struct Stage(Box<dyn Fn() -> AnyElement>);

    impl gpui::Render for Stage {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            (self.0)()
        }
    }

    fn draw_in_view(
        cx: &mut gpui::TestAppContext,
        build: impl Fn() -> AnyElement + 'static,
    ) -> &mut gpui::VisualTestContext {
        let (_, cx) = cx.add_window_view(move |_, _| Stage(Box::new(build)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx
    }

    #[test]
    fn a_working_tab_wears_the_working_dot_until_an_alert_takes_its_place() {
        let working = FanStyle {
            working: Some(gpui::yellow()),
            ..test_style(false)
        };
        let selector = |done, style| status_dot(pane(true, done), style).map(|(name, _)| name);
        assert_eq!(selector(false, test_style(false)), None);
        assert_eq!(
            selector(false, working),
            Some("sidebar-pane-fan-working-dot")
        );
        assert_eq!(selector(true, working), Some("sidebar-pane-fan-done-dot"));
    }

    #[test]
    fn a_lifted_tab_paints_its_icon_above_its_own_card_and_a_resting_one_below_it() {
        assert!(fan_layer(true) > super::super::tab_drag::LIFTED_ROW_LAYER);
        assert!(fan_layer(false) < super::super::tab_drag::LIFTED_ROW_LAYER);
    }

    fn test_style(on_screen: bool) -> FanStyle {
        FanStyle {
            light: false,
            needs_input: gpui::yellow(),
            errored: gpui::red(),
            finished: gpui::blue(),
            working: None,
            dot_ring: gpui::black(),
            on_screen,
            compact: false,
            flagged: true,
            animated: true,
            lifted: false,
        }
    }

    fn draw_fan_with(
        cx: &mut gpui::TestAppContext,
        panes: Vec<FanPane>,
        style: FanStyle,
        dot: &'static str,
    ) -> (
        Option<gpui::Bounds<gpui::Pixels>>,
        Option<gpui::Bounds<gpui::Pixels>>,
        bool,
    ) {
        take_hop_drawn();
        let cx = draw_in_view(cx, move || {
            div()
                .pt(px(8.))
                .child(render_pane_fan(1, &panes, style))
                .into_any_element()
        });
        (
            cx.debug_bounds("sidebar-pane-fan"),
            cx.debug_bounds(dot),
            take_hop_drawn(),
        )
    }

    fn draw_fan(
        cx: &mut gpui::TestAppContext,
        panes: Vec<FanPane>,
    ) -> (
        Option<gpui::Bounds<gpui::Pixels>>,
        Option<gpui::Bounds<gpui::Pixels>>,
        bool,
    ) {
        draw_fan_with(cx, panes, test_style(false), "sidebar-pane-fan-done-dot")
    }

    #[gpui::test]
    fn compact_rows_keep_only_the_leading_alert_card(cx: &mut gpui::TestAppContext) {
        let style = FanStyle {
            compact: true,
            ..test_style(false)
        };
        let (fan, dot, _) = draw_fan_with(
            cx,
            vec![
                pane(true, false),
                FanPane {
                    key: 1,
                    ..pane(false, true)
                },
            ],
            style,
            "sidebar-pane-fan-done-dot",
        );
        assert_eq!(fan.expect("compact icon").size.width, px(FAN_TILE_WIDTH));
        assert!(dot.is_some());
    }

    #[gpui::test]
    fn a_tab_of_three_panes_draws_a_three_tile_fan_and_a_done_pane_wears_the_dot_and_hops(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let (fan, dot, hops) = draw_fan(
            cx,
            vec![
                pane(true, false),
                FanPane {
                    agent: Some(TerminalAgent::Opencode),
                    ..pane(false, true)
                },
                FanPane {
                    agent: Some(TerminalAgent::ClaudeCode),
                    ..pane(false, false)
                },
            ],
        );
        let fan = fan.expect("the fan is drawn");
        assert_eq!(fan.size.width, px(fan_width(3)));
        assert_eq!(fan.size.height, px(SIDEBAR_ROW_LINE_HEIGHT));
        let dot = dot.expect("the done pane wears the dot");
        assert!(
            dot.right() > fan.left() + px(fan_slots(3)[0].width),
            "the done pane leads the fan and wears its dot past the front card"
        );
        assert_eq!(hops, !crate::ui_primitives::reduce_motion());
    }

    #[gpui::test]
    fn a_fan_with_nothing_done_draws_no_dot_and_asks_the_clock_for_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let (fan, dot, hops) = draw_fan(cx, vec![pane(true, false); 2]);
        assert!(fan.is_some());
        assert!(dot.is_none());
        assert!(!hops);
    }

    #[gpui::test]
    fn with_the_animation_switch_off_an_alerted_pane_keeps_its_dot_and_holds_still(
        cx: &mut gpui::TestAppContext,
    ) {
        begin_sidebar_frame(true);
        let still = FanStyle {
            animated: false,
            ..test_style(false)
        };
        let blocked = FanPane {
            alert: Some(FanAlert::NeedsInput),
            ..pane(false, false)
        };
        let (_, dot, hops) =
            draw_fan_with(cx, vec![blocked], still, "sidebar-pane-fan-needs-input-dot");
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
            let alerted = FanPane {
                alert: Some(alert),
                ..pane(false, false)
            };
            let (fan, shown, hops) =
                draw_fan_with(cx, vec![pane(true, false), alerted], quiet, dot);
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
            let waiting = FanPane {
                alert: Some(alert),
                ..pane(false, false)
            };
            let (_, shown, hops) =
                draw_fan_with(cx, vec![pane(true, false), waiting], test_style(false), dot);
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
        let waiting = FanPane {
            alert: Some(FanAlert::NeedsInput),
            ..pane(false, false)
        };
        let (_, dot, hops) = draw_fan_with(
            cx,
            vec![waiting],
            test_style(true),
            "sidebar-pane-fan-needs-input-dot",
        );
        assert!(dot.is_some());
        assert!(!hops);
    }

    #[test]
    fn a_pane_that_needs_input_leads_an_errored_one_which_leads_a_finished_one() {
        let alerted = |alert| FanPane {
            alert: Some(alert),
            ..pane(false, false)
        };
        let ordered = fan_order(&[
            pane(true, false),
            alerted(FanAlert::Finished),
            alerted(FanAlert::Errored),
            alerted(FanAlert::NeedsInput),
        ]);
        let alerts: Vec<_> = ordered.iter().map(|pane| pane.alert).collect();
        assert_eq!(
            alerts,
            [
                Some(FanAlert::NeedsInput),
                Some(FanAlert::Errored),
                Some(FanAlert::Finished),
                None
            ]
        );
        assert!(ordered[3].focused);
    }

    #[gpui::test]
    fn an_inactive_window_keeps_the_dot_but_stops_the_hop(cx: &mut gpui::TestAppContext) {
        begin_sidebar_frame(false);
        let (_, dot, hops) = draw_fan(cx, vec![pane(false, true)]);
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
        assert!(cards[0].pose.left < was(3).map_or(0., |pose| pose.left));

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
    fn a_pane_that_finished_unseen_leads_then_the_focused_one_then_the_rest_in_layout_order() {
        let panes = [
            FanPane {
                agent: Some(TerminalAgent::Codex),
                ..pane(false, false)
            },
            pane(false, true),
            FanPane {
                agent: Some(TerminalAgent::ClaudeCode),
                ..pane(true, false)
            },
            FanPane {
                agent: Some(TerminalAgent::Gemini),
                ..pane(false, false)
            },
        ];
        let ordered = fan_order(&panes);
        assert_eq!(
            ordered[0].alert,
            Some(FanAlert::Finished),
            "a card that finished behind the others comes to the front"
        );
        assert_eq!(ordered[1].agent, Some(TerminalAgent::ClaudeCode));
        assert_eq!(ordered[2].agent, Some(TerminalAgent::Codex));
        assert_eq!(ordered[3].agent, Some(TerminalAgent::Gemini));
    }

    #[test]
    fn ten_panes_fan_out_at_most_six_tiles_and_keep_the_focused_and_done_ones() {
        let mut panes = vec![pane(false, false); 10];
        panes[8] = pane(false, true);
        panes[9] = pane(true, false);
        let ordered = fan_order(&panes);
        assert_eq!(ordered.len(), FAN_MAX_TILES);
        assert!(ordered[0].alert.is_some());
        assert!(ordered[1].focused);
    }

    #[test]
    fn each_tile_behind_is_smaller_peeks_out_to_the_right_and_stays_centered_on_the_line() {
        let slots = fan_slots(FAN_MAX_TILES);
        assert_eq!(slots[0].left, 0.);
        assert_eq!(
            (slots[0].width, slots[0].height),
            (24., 20.),
            "the front tile fills the title line"
        );
        for pair in slots.windows(2) {
            let (front, back) = (pair[0], pair[1]);
            assert!(back.width < front.width && back.height < front.height);
            assert!(back.left + back.width > front.left + front.width);
            let center = |slot: FanSlot| slot.top + slot.height / 2.;
            assert!((center(front) - center(back)).abs() < 1e-4);
        }
        assert_eq!(fan_width(1), FAN_TILE_WIDTH);
        assert!(
            fan_width(FAN_MAX_TILES) <= 51.,
            "{}",
            fan_width(FAN_MAX_TILES)
        );
        assert_eq!(fan_width(0), 0.);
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
