use std::cell::Cell;
use std::time::Duration;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Task, div, prelude::FluentBuilder, px, svg,
};

use crate::app::pull_request::{PrState, PullRequest};
use crate::ui_primitives::{TooltipDelayExt, animation_clock};

use super::loader::{LoaderLook, loader_height, render_loader};
use super::{SIDEBAR_LANE_GLYPH_SIZE, SidebarAgentState, SidebarAgentSummary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    Agent(SidebarAgentSummary),
    PullRequest(PullRequest),
}

pub(super) fn infer_lane(
    agent: Option<SidebarAgentSummary>,
    pull_request: Option<PullRequest>,
) -> Option<Lane> {
    if let Some(summary) = agent {
        return Some(Lane::Agent(summary));
    }
    pull_request
        .filter(|pr| pr.state != PrState::Closed)
        .map(Lane::PullRequest)
}

impl Lane {
    pub(super) fn word(self) -> &'static str {
        match self {
            Lane::Agent(summary) => match summary.state {
                SidebarAgentState::NeedsInput => "Need you",
                SidebarAgentState::Errored => "Error",
                SidebarAgentState::Thinking => "",
                SidebarAgentState::Finished => "Done",
            },
            Lane::PullRequest(_) => "",
        }
    }

    fn is_badge(self) -> bool {
        matches!(self, Lane::Agent(summary) if summary.state != SidebarAgentState::Thinking)
    }

    pub(super) fn label(self) -> String {
        match self {
            Lane::Agent(summary) if summary.count > 1 => {
                format!("{} {}", self.word(), summary.count)
                    .trim_start()
                    .to_string()
            }
            _ => self.word().to_string(),
        }
    }
}

pub(super) fn pull_request_glyph(state: PrState) -> &'static str {
    match state {
        PrState::Merged => "icons/git-merge.svg",
        PrState::Open | PrState::Draft | PrState::Closed => "icons/git-pull-request.svg",
    }
}

pub(super) fn pull_request_tooltip(pr: PullRequest) -> SharedString {
    let state = match pr.state {
        PrState::Open => "open",
        PrState::Draft => "draft",
        PrState::Merged => "merged",
        PrState::Closed => "closed",
    };
    format!("Pull request #{} {state}", pr.number).into()
}

pub(super) fn lane_visual(
    lane: Lane,
    loader: LoaderLook,
    ui: crate::theme::ColorPalette,
) -> (gpui::Hsla, AnyElement) {
    let icon = |path: &'static str, color: gpui::Hsla| {
        svg()
            .size(px(SIDEBAR_LANE_GLYPH_SIZE))
            .flex_none()
            .path(path)
            .text_color(color)
            .into_any_element()
    };
    match lane {
        Lane::Agent(summary) => match summary.state {
            SidebarAgentState::NeedsInput => {
                let color = crate::app::constants::sidebar_needs_input_color();
                (color, icon("icons/bell.svg", color))
            }
            SidebarAgentState::Errored => {
                (ui.danger_color, icon("icons/x_circle.svg", ui.danger_color))
            }
            SidebarAgentState::Thinking => {
                let color = loader.color(summary.tint, ui.text_muted_color);
                (color, render_loader(loader.style, color))
            }
            SidebarAgentState::Finished => {
                let color = crate::app::constants::sidebar_finished_color();
                (
                    color,
                    div()
                        .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(7.)).rounded_full().bg(color))
                        .into_any_element(),
                )
            }
        },
        Lane::PullRequest(pr) => {
            let color = pr.state.color(ui);
            (color, icon(pull_request_glyph(pr.state), color))
        }
    }
}

pub(super) fn render_lane(
    lane: Lane,
    row_key: &str,
    tooltip: SharedString,
    loader: LoaderLook,
    ui: crate::theme::ColorPalette,
) -> AnyElement {
    let (color, glyph) = lane_visual(lane, loader, ui);
    let glyph_top = match lane {
        Lane::Agent(summary) if summary.state == SidebarAgentState::Thinking => {
            super::sidebar_glyph_top(loader_height(loader.style))
        }
        _ => super::sidebar_lane_glyph_top(),
    };
    let slot = div()
        .id(SharedString::from(format!("lane-{row_key}")))
        .flex_none()
        .h(px(20.))
        .flex()
        .flex_row()
        .items_start()
        .justify_end()
        .gap(px(3.))
        .text_size(crate::ui_primitives::LABEL_XS)
        .line_height(px(20.))
        .font_features(super::tabular_numerals())
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .text_color(color)
        .aria_label(tooltip.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip));
    if lane.is_badge() {
        return slot
            .child(render_status_badge(lane.label(), row_key, color))
            .into_any_element();
    }
    slot.child(div().flex_none().mt(px(glyph_top)).child(glyph))
        .when(!lane.label().is_empty(), |slot| {
            let ink_height_em = if lane.word().is_empty() {
                super::GEIST_CAP_HEIGHT_EM
            } else {
                super::GEIST_X_HEIGHT_EM
            };
            let label_axis = super::sidebar_text_ink_axis(
                crate::ui_primitives::LABEL_XS.as_f32(),
                ink_height_em,
            );
            let drop = (super::sidebar_lane_glyph_center() - label_axis).round();
            slot.child(div().relative().top(px(drop)).child(lane.label()))
        })
        .into_any_element()
}

pub(super) fn render_status_badge(label: String, key: &str, color: gpui::Hsla) -> AnyElement {
    let tint = if crate::theme::active_palette().background.l > 0.5 {
        STATUS_BADGE_TINT_LIGHT
    } else {
        STATUS_BADGE_TINT_DARK
    };
    crate::ui_primitives::squircle_skin(
        div()
            .id(SharedString::from(format!("status-badge-{key}")))
            .flex_none()
            .mt(px(super::sidebar_glyph_top(STATUS_BADGE_HEIGHT)))
            .h(px(STATUS_BADGE_HEIGHT))
            .px(px(STATUS_BADGE_PADDING_X))
            .flex()
            .items_center()
            .text_size(crate::ui_primitives::BODY)
            .line_height(px(STATUS_BADGE_HEIGHT))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .text_color(color)
            .debug_selector({
                let key = key.to_string();
                move || format!("status-badge-{key}")
            }),
        SharedString::from(format!("status-badge-group-{key}")),
        STATUS_BADGE_RADIUS,
        Some(color.opacity(tint)),
        None,
    )
    .child(label)
    .into_any_element()
}

pub(super) fn render_lane_slot(
    lane: Option<Lane>,
    row_key: &str,
    tooltip: impl FnOnce(SidebarAgentSummary) -> SharedString,
    loader: LoaderLook,
    ui: crate::theme::ColorPalette,
) -> AnyElement {
    match lane {
        Some(lane) => {
            let tooltip = match lane {
                Lane::Agent(summary) => tooltip(summary),
                Lane::PullRequest(pr) => pull_request_tooltip(pr),
            };
            div()
                .flex_none()
                .child(render_lane(lane, row_key, tooltip, loader, ui))
                .into_any_element()
        }
        None => div().flex_none().into_any_element(),
    }
}

const STATUS_BADGE_HEIGHT: f32 = 18.0;
const STATUS_BADGE_PADDING_X: f32 = 6.0;
const STATUS_BADGE_RADIUS: gpui::Pixels = px(6.0);
const STATUS_BADGE_TINT_DARK: f32 = 0.16;
const STATUS_BADGE_TINT_LIGHT: f32 = 0.08;

const COMET_TRAIL_DOT_SIZE: f32 = 3.0;
const COMET_TRAIL_DOT_GAP: f32 = 1.0;

const SPINNER_STEPS: u64 = 8;
const SPINNER_STEP_MS: u64 = animation_clock::ANIMATION_STEP_MS;
const SPINNER_CYCLE_MS: u64 = SPINNER_STEP_MS * SPINNER_STEPS;

thread_local! {
    static SPINNER_STEP: Cell<Option<Duration>> = const { Cell::new(None) };
    static SHIMMER_DRAWN: Cell<bool> = const { Cell::new(false) };
}

fn spinner_head(elapsed: Duration) -> usize {
    let cycle_elapsed = elapsed.as_millis() % u128::from(SPINNER_CYCLE_MS);
    (cycle_elapsed * u128::from(SPINNER_STEPS) / u128::from(SPINNER_CYCLE_MS)) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClockDemand {
    spinner: Option<Duration>,
    shimmer: bool,
    hop: bool,
}

impl ClockDemand {
    fn until_next_wake(self, elapsed: Duration) -> Duration {
        let spinner = self
            .spinner
            .map(|step| animation_clock::until_next_tick(elapsed, step));
        let shimmer = self
            .shimmer
            .then(|| crate::ui_primitives::shimmer::until_next_shimmer_frame(elapsed));
        let hop = self
            .hop
            .then(|| super::pane_fan::until_next_hop_frame(elapsed));
        spinner
            .into_iter()
            .chain(shimmer)
            .chain(hop)
            .min()
            .unwrap_or(Duration::MAX)
    }
}

pub(super) fn mark_spinner_drawn(step: Duration) {
    SPINNER_STEP.with(|fastest| {
        fastest.set(Some(fastest.get().map_or(step, |known| known.min(step))));
    });
}

fn mark_stepped_spinner_drawn() {
    mark_spinner_drawn(Duration::from_millis(SPINNER_STEP_MS));
}

fn take_spinner_step() -> Option<Duration> {
    SPINNER_STEP.with(Cell::take)
}

pub(super) fn spinner_step_of<T>(draw: impl FnOnce() -> T) -> (T, Option<Duration>) {
    let pending = take_spinner_step();
    let drawn = draw();
    (drawn, SPINNER_STEP.with(|step| step.replace(pending)))
}

pub(super) fn mark_shimmer_drawn() {
    SHIMMER_DRAWN.with(|drawn| drawn.set(true));
}

fn take_shimmer_drawn() -> bool {
    SHIMMER_DRAWN.with(|drawn| drawn.replace(false))
}

#[derive(Default)]
pub(crate) struct SpinnerClock {
    ticker: Option<(ClockDemand, Task<()>)>,
}

impl SpinnerClock {
    pub(crate) fn sync<V: 'static>(&mut self, cx: &mut Context<V>) {
        self.run(
            ClockDemand {
                spinner: take_spinner_step(),
                shimmer: take_shimmer_drawn(),
                hop: super::pane_fan::take_hop_drawn(),
            },
            cx,
        );
    }

    pub(super) fn follow_spinner<V: 'static>(
        &mut self,
        spinner: Option<Duration>,
        cx: &mut Context<V>,
    ) {
        self.run(
            ClockDemand {
                spinner,
                shimmer: false,
                hop: false,
            },
            cx,
        );
    }

    fn run<V: 'static>(&mut self, demand: ClockDemand, cx: &mut Context<V>) {
        if demand.spinner.is_none() && !demand.shimmer && !demand.hop {
            self.ticker = None;
            return;
        }
        if self
            .ticker
            .as_ref()
            .is_some_and(|(running, _)| *running == demand)
        {
            return;
        }
        let ticker = cx.spawn(async move |view, cx| {
            loop {
                let executor = cx.background_executor().clone();
                let elapsed = executor
                    .now()
                    .saturating_duration_since(animation_clock::animation_epoch());
                executor.timer(demand.until_next_wake(elapsed)).await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        self.ticker = Some((demand, ticker));
    }

    #[cfg(test)]
    fn running(&self) -> bool {
        self.ticker.is_some()
    }
}

pub(super) const WORKING_DOT_SIZE: f32 = 3.5;
pub(super) const WORKING_DOT_PITCH: f32 = 5.5;
const WORKING_DOTS: usize = 3;
const WORKING_DOT_CYCLE_S: f32 = 1.2;
const WORKING_DOT_OFFSET_S: f32 = 0.2;
const WORKING_DOT_FLOOR: f32 = 0.3;
const WORKING_DOT_PEAK: f32 = 0.85;

fn ease_in_out_quad(x: f32) -> f32 {
    if x < 0.5 {
        2. * x * x
    } else {
        1. - (2. - 2. * x).powi(2) / 2.
    }
}

pub(super) fn working_dot_opacity(elapsed: Duration, dot: usize) -> f32 {
    let step = u128::from(SPINNER_STEP_MS);
    let sampled_ms = elapsed.as_millis() / step * step;
    let seconds = sampled_ms as f32 / 1000.;
    let phase = (seconds - WORKING_DOT_OFFSET_S * dot as f32).rem_euclid(WORKING_DOT_CYCLE_S)
        / WORKING_DOT_CYCLE_S;
    let lift = if phase < 0.25 {
        ease_in_out_quad(phase * 4.)
    } else if phase < 0.5 {
        1. - ease_in_out_quad((phase - 0.25) * 4.)
    } else {
        0.
    };
    WORKING_DOT_FLOOR * (1. - lift) + WORKING_DOT_PEAK * lift
}

const WORKING_PULSE_CYCLE_S: f32 = 1.4;
const WORKING_PULSE_FLOOR: f32 = 0.35;

fn working_pulse_opacity(elapsed: Duration) -> f32 {
    let phase = (elapsed.as_secs_f32() / WORKING_PULSE_CYCLE_S).fract();
    let wave = ((std::f32::consts::TAU * phase).sin() + 1.) / 2.;
    WORKING_PULSE_FLOOR + (1. - WORKING_PULSE_FLOOR) * wave
}

pub(super) fn working_pulse() -> f32 {
    if crate::ui_primitives::reduce_motion() {
        return 1.;
    }
    mark_stepped_spinner_drawn();
    working_pulse_opacity(animation_clock::animation_epoch().elapsed())
}

pub(super) fn render_working_dots(color: gpui::Hsla) -> AnyElement {
    let elapsed = if crate::ui_primitives::reduce_motion() {
        Duration::from_millis(SPINNER_STEP_MS * 3)
    } else {
        mark_stepped_spinner_drawn();
        animation_clock::animation_epoch().elapsed()
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(WORKING_DOT_PITCH - WORKING_DOT_SIZE))
        .debug_selector(|| "sidebar-row-working-dots".into())
        .children((0..WORKING_DOTS).map(|dot| {
            div()
                .flex_none()
                .size(px(WORKING_DOT_SIZE))
                .rounded_full()
                .debug_selector(move || format!("sidebar-row-working-dot-{dot}"))
                .bg(color.opacity(working_dot_opacity(elapsed, dot)))
        }))
        .into_any_element()
}

pub(super) fn render_comet_trail_loader(color: gpui::Hsla) -> AnyElement {
    comet_trail_loader(color, !crate::ui_primitives::reduce_motion())
}

fn comet_trail_loader(color: gpui::Hsla, animate: bool) -> AnyElement {
    let loader = div()
        .size(px(SIDEBAR_LANE_GLYPH_SIZE))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(COMET_TRAIL_DOT_GAP));
    let head = if animate {
        mark_stepped_spinner_drawn();
        spinner_head(animation_clock::animation_epoch().elapsed())
    } else {
        0
    };
    comet_trail_matrix(loader, head, color).into_any_element()
}

fn comet_trail_matrix(loader: gpui::Div, head: usize, color: gpui::Hsla) -> gpui::Div {
    const MATRIX_SIZE: usize = 3;
    const PERIMETER: usize = 8;
    const BASE_OPACITY: f32 = 0.06;
    const TAIL_OPACITIES: [f32; 3] = [0.8144, 0.4864, 0.2568];

    loader.children((0..MATRIX_SIZE).map(|row| {
        div()
            .h(px(COMET_TRAIL_DOT_SIZE))
            .flex_none()
            .flex()
            .flex_row()
            .gap(px(COMET_TRAIL_DOT_GAP))
            .children((0..MATRIX_SIZE).map(move |col| {
                let order = match (row, col) {
                    (0, 0) => Some(0),
                    (0, 1) => Some(1),
                    (0, 2) => Some(2),
                    (1, 2) => Some(3),
                    (2, 2) => Some(4),
                    (2, 1) => Some(5),
                    (2, 0) => Some(6),
                    (1, 0) => Some(7),
                    _ => None,
                };
                let opacity = order.map_or_else(
                    || if head.is_multiple_of(2) { 0.1 } else { 0.18 },
                    |order| {
                        let trail = (head + PERIMETER - order) % PERIMETER;
                        TAIL_OPACITIES.get(trail).copied().unwrap_or(BASE_OPACITY)
                    },
                );

                div()
                    .size(px(COMET_TRAIL_DOT_SIZE))
                    .flex_none()
                    .rounded_full()
                    .bg(color.opacity(opacity))
            }))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_working_pulse_breathes_between_its_floor_and_full_ink() {
        let at = |ms| super::working_pulse_opacity(Duration::from_millis(ms));
        let close = |got: f32, want: f32| assert!((got - want).abs() < 0.001, "{got} for {want}");
        close(at(350), 1.);
        close(at(1_050), 0.35);
        close(at(1_750), 1.);
    }

    #[test]
    fn the_working_dots_follow_the_opacity_curve_on_the_animation_grid() {
        let at = |ms: u64, dot: usize| working_dot_opacity(Duration::from_millis(ms), dot);
        let close = |value: f32, expected: f32| (value - expected).abs() < 1e-4;
        assert!(close(at(0, 0), 0.30), "the cycle starts at rest");
        assert!(close(at(90, 0), 0.30 + 0.55 * 2. * 0.3f32.powi(2)));
        assert!(close(at(270, 0), 0.30 + 0.55 * (1. - 0.2f32.powi(2) / 2.)));
        assert!(close(at(360, 0), 0.30 + 0.55 * (1. - 2. * 0.2f32.powi(2))));
        assert!(
            close(at(630, 0), 0.30),
            "the second half of the cycle rests"
        );
        assert!(
            close(at(270, 1), 0.30 + 0.55 * 2. * (0.07f32 / 1.2 * 4.).powi(2)),
            "each dot runs 0.2 s behind the one before"
        );
        assert_eq!(at(100, 0), at(90, 0), "sampled on the 90 ms grid");
        assert_eq!(at(179, 2), at(90, 2));
        for ms in (0..2_400).step_by(10) {
            for dot in 0..3 {
                let opacity = at(ms, dot);
                assert!(
                    (0.30..=0.85).contains(&opacity),
                    "{ms} ms dot {dot}: {opacity}"
                );
            }
        }
        assert!(close(at(300, 0), at(270, 0)));
    }

    use gpui::AppContext;

    use crate::app::pull_request::{PrState, PullRequest};

    fn pr(state: PrState) -> PullRequest {
        PullRequest { number: 46, state }
    }

    #[test]
    fn the_shared_clock_wakes_for_whichever_of_spinner_and_shimmer_comes_first() {
        let spinner = ClockDemand {
            spinner: Some(Duration::from_millis(SPINNER_STEP_MS)),
            shimmer: false,
            hop: false,
        };
        let both = ClockDemand {
            spinner: Some(Duration::from_millis(SPINNER_STEP_MS)),
            shimmer: true,
            hop: false,
        };
        let band_on_text = Duration::from_millis(1_700);
        let between_passes = Duration::from_millis(2_573);
        assert_eq!(
            spinner.until_next_wake(between_passes),
            animation_clock::until_next_tick(
                between_passes,
                Duration::from_millis(SPINNER_STEP_MS)
            )
        );
        assert!(both.until_next_wake(band_on_text) <= Duration::from_millis(34));
        let hop = ClockDemand {
            spinner: None,
            shimmer: false,
            hop: true,
        };
        assert_eq!(
            hop.until_next_wake(between_passes),
            super::super::pane_fan::until_next_hop_frame(between_passes),
            "a done tab alone wakes the clock only for its hops"
        );
        assert_eq!(
            both.until_next_wake(between_passes),
            spinner.until_next_wake(between_passes),
            "between passes the shimmer adds no wake-ups to the spinner's"
        );
    }

    #[test]
    fn a_smooth_loader_asks_for_three_frames_where_a_stepped_one_asks_for_one() {
        use paneflow_config::schema::SidebarLoader;

        for &style in SidebarLoader::ALL {
            take_spinner_step();
            let _ = render_loader(style, gpui::white());
            let expected = match style {
                SidebarLoader::Dots | SidebarLoader::Matrix => 90,
                _ => 30,
            };
            assert_eq!(
                take_spinner_step(),
                Some(Duration::from_millis(expected)),
                "{style:?}"
            );
        }
    }

    #[test]
    fn a_loader_preview_leaves_the_pending_sidebar_step_alone() {
        use paneflow_config::schema::SidebarLoader;

        take_spinner_step();
        mark_stepped_spinner_drawn();
        let (_, step) = spinner_step_of(|| render_loader(SidebarLoader::Infinity, gpui::white()));
        assert_eq!(step, Some(Duration::from_millis(30)));
        assert_eq!(
            take_spinner_step(),
            Some(Duration::from_millis(SPINNER_STEP_MS))
        );
    }

    #[test]
    fn a_loader_built_after_the_sidebar_sync_can_ask_for_its_clock_ahead() {
        use paneflow_config::schema::SidebarLoader;

        for &style in SidebarLoader::ALL {
            let (_, drawn) = spinner_step_of(|| render_loader(style, gpui::white()));
            let ((), asked) = spinner_step_of(|| super::super::loader::ask_for_clock(style));
            assert_eq!(asked, drawn, "{style:?}");
        }
    }

    #[test]
    fn an_agent_state_outranks_the_pull_request() {
        let working = SidebarAgentSummary {
            state: SidebarAgentState::Thinking,
            count: 1,
            tint: crate::agent_launcher::TerminalAgent::ClaudeCode.accent(),
        };
        assert_eq!(
            infer_lane(Some(working), Some(pr(PrState::Open))),
            Some(Lane::Agent(working))
        );
        assert_eq!(
            infer_lane(None, Some(pr(PrState::Open))),
            Some(Lane::PullRequest(pr(PrState::Open)))
        );
    }

    #[test]
    fn the_working_loader_takes_the_runtime_accent_only_when_tinted_and_is_muted_otherwise() {
        let ui = crate::theme::active_palette();
        let accent = crate::agent_launcher::TerminalAgent::ClaudeCode
            .accent()
            .expect("Claude Code declares an accent");
        let working = |tint| {
            Lane::Agent(SidebarAgentSummary {
                state: SidebarAgentState::Thinking,
                count: 1,
                tint,
            })
        };
        let accent_color: gpui::Hsla = gpui::rgb(accent).into();
        let color = |tint, tinted| {
            let loader = LoaderLook {
                tinted,
                ..LoaderLook::DEFAULT
            };
            lane_visual(working(tint), loader, ui).0
        };
        assert_eq!(color(Some(accent), false), ui.text_muted_color);
        assert_eq!(color(Some(accent), true), accent_color);
        assert_eq!(color(None, true), ui.text_muted_color);
    }

    #[test]
    fn a_closed_pull_request_draws_no_lane() {
        assert_eq!(infer_lane(None, Some(pr(PrState::Closed))), None);
        assert_eq!(infer_lane(None, None), None);
    }

    #[test]
    fn agent_lanes_answer_with_a_word_and_pull_requests_with_their_glyph_alone() {
        let summary = |state, count| {
            Lane::Agent(SidebarAgentSummary {
                state,
                count,
                tint: None,
            })
        };
        assert_eq!(
            summary(SidebarAgentState::NeedsInput, 1).label(),
            "Need you"
        );
        assert_eq!(
            summary(SidebarAgentState::NeedsInput, 2).label(),
            "Need you 2"
        );
        assert_eq!(summary(SidebarAgentState::Errored, 1).label(), "Error");
        assert_eq!(summary(SidebarAgentState::Thinking, 1).label(), "");
        assert_eq!(summary(SidebarAgentState::Thinking, 2).label(), "2");
        assert_eq!(summary(SidebarAgentState::Finished, 3).label(), "Done 3");
        for state in [PrState::Open, PrState::Draft, PrState::Merged] {
            assert_eq!(Lane::PullRequest(pr(state)).label(), "");
        }
        assert_eq!(pull_request_glyph(PrState::Merged), "icons/git-merge.svg");
        assert_eq!(
            pull_request_glyph(PrState::Open),
            "icons/git-pull-request.svg"
        );
    }

    #[test]
    fn the_stepped_spinner_keeps_eight_positions_over_a_720_ms_cycle() {
        let heads: Vec<usize> = (0..SPINNER_CYCLE_MS)
            .map(|ms| spinner_head(Duration::from_millis(ms)))
            .collect();
        for (step, window) in heads.chunks(SPINNER_STEP_MS as usize).enumerate() {
            assert!(
                window.iter().all(|head| *head == step),
                "step {step}: {window:?}"
            );
        }
        assert_eq!(spinner_head(Duration::from_millis(SPINNER_CYCLE_MS)), 0);
        assert_eq!(
            spinner_head(Duration::from_millis(SPINNER_CYCLE_MS + 91)),
            1
        );
        assert_eq!(
            animation_clock::until_next_tick(
                Duration::ZERO,
                Duration::from_millis(SPINNER_STEP_MS)
            ),
            Duration::from_millis(91)
        );
        assert_eq!(
            animation_clock::until_next_tick(
                Duration::from_millis(89),
                Duration::from_millis(SPINNER_STEP_MS)
            ),
            Duration::from_millis(2)
        );
        assert_eq!(
            animation_clock::until_next_tick(
                Duration::from_millis(181),
                Duration::from_millis(SPINNER_STEP_MS)
            ),
            Duration::from_millis(90)
        );
    }

    struct SpinnerHarness {
        spinners: usize,
        animate: bool,
        clock: SpinnerClock,
    }

    impl gpui::Render for SpinnerHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            let color = gpui::white();
            let root =
                div().children((0..self.spinners).map(|_| comet_trail_loader(color, self.animate)));
            self.clock.sync(cx);
            root
        }
    }

    fn spinner_view(
        cx: &mut gpui::TestAppContext,
        spinners: usize,
        animate: bool,
    ) -> (
        gpui::Entity<SpinnerHarness>,
        gpui::VisualTestContext,
        std::rc::Rc<std::cell::Cell<usize>>,
    ) {
        let (view, mut cx) = cx.add_window_view(move |_, _| SpinnerHarness {
            spinners,
            animate,
            clock: SpinnerClock::default(),
        });
        let notifies = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = notifies.clone();
        cx.update(|window, cx| {
            cx.observe(&view, move |_, _| counted.set(counted.get() + 1))
                .detach();
            window.draw(cx);
        });
        (view, cx, notifies)
    }

    fn run_for(cx: &mut gpui::VisualTestContext, span: Duration) {
        let step = Duration::from_millis(30);
        let mut elapsed = Duration::ZERO;
        while elapsed < span {
            cx.advance_clock(step);
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| window.draw(cx));
            elapsed += step;
        }
    }

    #[gpui::test]
    fn eight_thinking_agents_share_one_clock(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, notifies) = spinner_view(cx, 8, true);
        let cx = &mut cx;
        assert!(view.read_with(cx, |view, _| view.clock.running()));
        run_for(cx, Duration::from_secs(1));
        let woken = notifies.get();
        assert!((10..=12).contains(&woken), "{woken} wakes in one second");
    }

    #[gpui::test]
    fn reduce_motion_draws_a_static_spinner_without_a_clock(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, notifies) = spinner_view(cx, 3, false);
        let cx = &mut cx;
        assert!(!view.read_with(cx, |view, _| view.clock.running()));
        run_for(cx, Duration::from_secs(1));
        assert_eq!(notifies.get(), 0);
    }

    struct BusyTerminal;

    impl gpui::Render for BusyTerminal {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut Context<Self>,
        ) -> impl IntoElement {
            div().size_full()
        }
    }

    struct CachedSidebarRoot {
        sidebar: gpui::Entity<CountedSpinner>,
        terminal: gpui::Entity<BusyTerminal>,
        renders: usize,
    }

    impl gpui::Render for CachedSidebarRoot {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.renders += 1;
            div()
                .size_full()
                .flex()
                .child(
                    self.sidebar
                        .clone()
                        .cached(gpui::StyleRefinement::default().w(px(200.)).h_full()),
                )
                .child(self.terminal.clone())
        }
    }

    struct CountedSpinner {
        renders: usize,
        clock: SpinnerClock,
    }

    impl gpui::Render for CountedSpinner {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.renders += 1;
            let root = div().child(comet_trail_loader(gpui::white(), true));
            self.clock.sync(cx);
            root
        }
    }

    #[gpui::test]
    fn a_cached_sidebar_keeps_its_spinner_moving_and_skips_terminal_frames(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, mut cx) = cx.add_window_view(|_, cx| CachedSidebarRoot {
            sidebar: cx.new(|_| CountedSpinner {
                renders: 0,
                clock: SpinnerClock::default(),
            }),
            terminal: cx.new(|_| BusyTerminal),
            renders: 0,
        });
        let cx = &mut cx;
        cx.update(|window, cx| window.draw(cx));
        let (sidebar, terminal) =
            root.read_with(cx, |root, _| (root.sidebar.clone(), root.terminal.clone()));
        let sidebar_before = sidebar.read_with(cx, |view, _| view.renders);
        let root_before = root.read_with(cx, |root, _| root.renders);
        let step = Duration::from_millis(10);
        for _ in 0..100 {
            terminal.update(cx, |_, cx| cx.notify());
            cx.advance_clock(step);
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| window.draw(cx));
        }
        let root_renders = root.read_with(cx, |root, _| root.renders) - root_before;
        let sidebar_renders = sidebar.read_with(cx, |view, _| view.renders) - sidebar_before;
        assert!(root_renders >= 100, "{root_renders} root renders");
        assert!(
            (10..=12).contains(&sidebar_renders),
            "{sidebar_renders} sidebar renders in one second of terminal frames"
        );
    }

    #[gpui::test]
    fn the_clock_stops_when_the_last_spinner_leaves_the_tree(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, notifies) = spinner_view(cx, 2, true);
        let cx = &mut cx;
        run_for(cx, Duration::from_millis(300));
        assert!(notifies.get() > 0);
        view.update(cx, |view, cx| {
            view.spinners = 0;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx));
        assert!(!view.read_with(cx, |view, _| view.clock.running()));
        let after_close = notifies.get();
        run_for(cx, Duration::from_secs(1));
        assert_eq!(notifies.get(), after_close, "no periodic wake survives");
    }

    struct SidebarWithOpenMenu {
        watched: crate::redraw_guard::WatchedView,
        clock: SpinnerClock,
    }

    impl gpui::Render for SidebarWithOpenMenu {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.watched.rendered();
            let menu = div()
                .absolute()
                .left(px(40.))
                .top(px(40.))
                .w(px(120.))
                .h(px(80.))
                .child("Rename");
            let root = div()
                .size_full()
                .child(comet_trail_loader(gpui::white(), true))
                .child(
                    gpui::deferred(crate::ui_primitives::menu_reveal("sidebar-menu", menu))
                        .priority(3),
                );
            self.clock.sync(cx);
            root
        }
    }

    struct CountedTerminal {
        watched: crate::redraw_guard::WatchedView,
    }

    impl gpui::Render for CountedTerminal {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.watched.rendered();
            div().size_full()
        }
    }

    struct SidebarMenuRoot {
        sidebar: gpui::Entity<SidebarWithOpenMenu>,
        terminals: Vec<gpui::Entity<CountedTerminal>>,
        renders: usize,
    }

    impl gpui::Render for SidebarMenuRoot {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.renders += 1;
            div()
                .size_full()
                .flex()
                .child(crate::app::sidebar::view::SidebarView::faded_column(
                    self.sidebar.clone().into(),
                    200.,
                    200.,
                    1.,
                    px(0.),
                ))
                .children(self.terminals.iter().map(|terminal| {
                    terminal
                        .clone()
                        .cached(gpui::StyleRefinement::default().w(px(200.)).h_full())
                }))
        }
    }

    #[gpui::test]
    fn an_open_sidebar_menu_and_a_thinking_agent_keep_terminals_idle_over_a_hundred_root_renders(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::redraw_guard::{WatchedView, assert_no_redraw_loop};

        let sidebar_watch = WatchedView::new("SidebarView");
        let terminal_watches = [
            WatchedView::new("TerminalView 1"),
            WatchedView::new("TerminalView 2"),
        ];
        let (root, mut cx) = cx.add_window_view({
            let sidebar_watch = sidebar_watch.clone();
            let terminal_watches = terminal_watches.clone();
            move |_, cx| SidebarMenuRoot {
                sidebar: cx.new(|_| SidebarWithOpenMenu {
                    watched: sidebar_watch,
                    clock: SpinnerClock::default(),
                }),
                terminals: terminal_watches
                    .into_iter()
                    .map(|watched| cx.new(|_| CountedTerminal { watched }))
                    .collect(),
                renders: 0,
            }
        });
        let cx = &mut cx;
        cx.run_until_parked_with_frame();
        run_for(cx, Duration::from_millis(300));

        let sidebar_before = sidebar_watch.renders.get();
        let terminals_before: Vec<usize> = terminal_watches
            .iter()
            .map(|watched| watched.renders.get())
            .collect();
        let root_before = root.read_with(cx, |root, _| root.renders);
        for _ in 0..100 {
            root.update(cx, |_, cx| cx.notify());
            cx.advance_clock(Duration::from_millis(10));
            cx.run_until_parked_with_frame();
        }
        let root_renders = root.read_with(cx, |root, _| root.renders) - root_before;
        let sidebar_renders = sidebar_watch.renders.get() - sidebar_before;
        assert!(root_renders >= 100, "{root_renders} root renders");
        assert!(
            (10..=12).contains(&sidebar_renders),
            "{sidebar_renders} sidebar renders in one second with a menu open"
        );
        for (watched, before) in terminal_watches.iter().zip(terminals_before) {
            assert_eq!(
                watched.renders.get(),
                before,
                "{} re-rendered while only the root and the sidebar changed",
                watched.name
            );
        }

        let mut watched = vec![sidebar_watch];
        watched.extend(terminal_watches);
        assert_no_redraw_loop(cx, &watched);
    }
}
