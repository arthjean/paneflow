use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{
    BoxShadow, Context, Div, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Task, Window, div, prelude::*, px, svg,
};

use crate::agent_launcher::TerminalAgent;
use crate::ui_primitives::lerp_color;

use super::artwork;
use super::demo::{Look, RADIUS, Raster, Scene, WIDTH};
use super::parts::{ARROW_RIGHT, settle};

pub(super) const HEIGHT: f32 = 250.;
pub(super) const HEIGHT_MIN: f32 = 176.;

const CARD_WIDTH: f32 = 202.;
const CARD_HEIGHT: f32 = 146.;
const CARD_SIDE: f32 = 20.;
const CARD_RADIUS: f32 = 12.;
const CARD_RADIUS_CLASSIC: f32 = 6.;
const HUB: f32 = 64.;
const MARK: gpui::Size<f32> = gpui::Size {
    width: 41.,
    height: 32.,
};
const MARK_REST: f32 = 0.25;
const SWAP: Duration = Duration::from_millis(300);

const DOT: f32 = 3.;
const DOT_GAP: f32 = 9.;
const DOT_TURN: Duration = Duration::from_millis(900);
const DOT_STEP: Duration = Duration::from_millis(50);
const GREETING: Duration = Duration::from_millis(2700);
const UNSEEN: Duration = Duration::from_secs(1);

struct Line {
    before: &'static str,
    key: &'static str,
    after: &'static str,
    becomes: &'static str,
}

const fn line(
    before: &'static str,
    key: &'static str,
    after: &'static str,
    becomes: &'static str,
) -> Line {
    Line {
        before,
        key,
        after,
        becomes,
    }
}

fn sample(source: &str) -> [Line; 3] {
    match source {
        "WezTerm" => [
            line("mods = \"ALT\", key = ", "\"d\"", "", "\"alt-d\""),
            line("mods = \"ALT\", key = ", "\"t\"", "", "\"alt-t\""),
            line("mods = \"ALT\", key = ", "\"w\"", "", "\"alt-w\""),
        ],
        "Alacritty" => [
            line("mods = \"Alt\", key = ", "\"D\"", "", "\"alt-d\""),
            line("mods = \"Alt\", key = ", "\"T\"", "", "\"alt-t\""),
            line("mods = \"Alt\", key = ", "\"W\"", "", "\"alt-w\""),
        ],
        "Ghostty" => [
            line("keybind = ", "alt+d", "", "\"alt-d\""),
            line("keybind = ", "alt+t", "", "\"alt-t\""),
            line("keybind = ", "alt+w", "", "\"alt-w\""),
        ],
        "kitty" => [
            line("map ", "alt+d", " new_window", "\"alt-d\""),
            line("map ", "alt+t", " new_tab", "\"alt-t\""),
            line("map ", "alt+w", " close_tab", "\"alt-w\""),
        ],
        "tmux" => [
            line("bind ", "v", " split-window", "\"ctrl-b v\""),
            line("bind ", "t", " new-window", "\"ctrl-b t\""),
            line("bind ", "w", " kill-pane", "\"ctrl-b w\""),
        ],
        "Zellij" => [
            line("bind ", "\"Alt d\"", " { NewPane; }", "\"alt-d\""),
            line("bind ", "\"Alt t\"", " { NewTab; }", "\"alt-t\""),
            line("bind ", "\"Alt w\"", " { Detach; }", "\"alt-w\""),
        ],
        _ => [
            line("\"keys\": ", "\"alt+shift+d\"", "", "\"alt-shift-d\""),
            line("\"keys\": ", "\"ctrl+shift+t\"", "", "\"ctrl-shift-t\""),
            line("\"keys\": ", "\"ctrl+shift+w\"", "", "\"ctrl-shift-w\""),
        ],
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Origin {
    name: &'static str,
    file: SharedString,
    others: usize,
}

impl Origin {
    pub(super) fn of(name: &'static str, path: Option<&Path>, others: usize) -> Self {
        let file = path
            .and_then(Path::file_name)
            .map(|file| file.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            name,
            file: file.into(),
            others,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Activity {
    Choosing,
    Running,
    Halted,
    Migrated,
}

struct Swap {
    from: Option<TerminalAgent>,
    to: Option<TerminalAgent>,
    started: Option<Instant>,
}

impl Swap {
    fn follow(&mut self, agent: Option<TerminalAgent>, now: Instant, instantly: bool) -> bool {
        if self.to == agent {
            return false;
        }
        self.from = std::mem::replace(&mut self.to, agent);
        self.started = (!instantly).then_some(now);
        true
    }

    fn share(&self, now: Instant) -> f32 {
        let elapsed = self.started.map_or(SWAP, |at| now.duration_since(at));
        if elapsed >= SWAP {
            return 1.;
        }
        settle(elapsed.as_secs_f32() / SWAP.as_secs_f32())
    }
}

fn flows(activity: Activity, since: Duration, still: bool) -> bool {
    !still
        && match activity {
            Activity::Choosing => since < GREETING,
            Activity::Running => true,
            Activity::Halted | Activity::Migrated => false,
        }
}

fn phase(since: Duration) -> f32 {
    let turn = DOT_TURN.as_millis();
    (since.as_millis() % turn) as f32 / turn as f32
}

pub(super) struct Route {
    look: Look,
    sky: Raster,
    drawing: Option<Task<()>>,
    origin: Origin,
    activity: Activity,
    swap: Swap,
    since: Instant,
    drawn: Instant,
    ticking: Option<Task<()>>,
}

impl Route {
    pub(super) fn new(
        look: Look,
        origin: Origin,
        agent: Option<TerminalAgent>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| this.sky.release(cx)).detach();
        let now = Instant::now();
        let mut this = Self {
            look,
            sky: Raster::default(),
            drawing: None,
            origin,
            activity: Activity::Choosing,
            swap: Swap {
                from: None,
                to: agent,
                started: None,
            },
            since: now,
            drawn: now,
            ticking: None,
        };
        this.draw(cx);
        this
    }

    pub(super) fn follow(
        &mut self,
        look: Look,
        origin: Origin,
        agent: Option<TerminalAgent>,
        activity: Activity,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let still = crate::ui_primitives::reduce_motion();
        let swapped = self.swap.follow(agent, now, still);
        let turned = self.activity != activity;
        let moved = self.origin != origin;
        let returned = now.duration_since(self.drawn) > UNSEEN;
        if swapped || turned || returned {
            self.since = now;
        }
        self.drawn = now;
        self.activity = activity;
        self.origin = origin;
        if self.look != look {
            self.look = look;
            self.draw(cx);
        } else if swapped || turned || moved {
            cx.notify();
        }
        self.tick(cx);
    }

    fn draw(&mut self, cx: &mut Context<Self>) {
        let look = self.look;
        self.drawing = Some(cx.spawn(async move |this, cx| {
            let drawn = cx
                .background_spawn(async move { look.rasterize(&look.over_the_sky("")) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.sky.replace(drawn, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn is_flowing(&self, now: Instant) -> bool {
        flows(
            self.activity,
            now.duration_since(self.since),
            crate::ui_primitives::reduce_motion(),
        )
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking.is_some() || !self.is_flowing(Instant::now()) {
            return;
        }
        self.ticking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DOT_STEP).await;
                let goes_on = this.update(cx, |this, cx| {
                    let now = Instant::now();
                    let goes_on = this.is_flowing(now) && now.duration_since(this.drawn) <= UNSEEN;
                    if !goes_on {
                        this.ticking = None;
                    }
                    cx.notify();
                    goes_on
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    #[cfg(test)]
    pub(super) fn shown_for_test(&self) -> (Option<TerminalAgent>, Activity) {
        (self.swap.to, self.activity)
    }
}

fn elevation(scene: &Scene) -> Vec<BoxShadow> {
    let shade = |opacity: f32| gpui::rgb(0x141032).alpha(opacity).into();
    vec![
        scene.ring(),
        BoxShadow::new(px(0.), scene.u(2.), shade(0.1)).blur_radius(scene.u(4.)),
        BoxShadow::new(px(0.), scene.u(14.), shade(0.24)).blur_radius(scene.u(32.)),
    ]
}

fn card(
    scene: &Scene,
    height: f32,
    title: Div,
    file: SharedString,
    lines: impl IntoIterator<Item = Div>,
) -> Div {
    div()
        .absolute()
        .top(scene.u((height - CARD_HEIGHT) / 2.))
        .w(scene.u(CARD_WIDTH))
        .h(scene.u(CARD_HEIGHT))
        .overflow_hidden()
        .rounded(scene.u(if scene.rounded {
            CARD_RADIUS
        } else {
            CARD_RADIUS_CLASSIC
        }))
        .bg(scene.pane_color())
        .shadow(elevation(scene))
        .child(
            title
                .h(scene.u(36.))
                .px(scene.u(12.))
                .flex()
                .items_center()
                .gap(scene.u(8.))
                .whitespace_nowrap()
                .text_size(scene.u(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(scene.ui.text_color),
        )
        .child(
            scene
                .lines()
                .px(scene.u(14.))
                .line_height(scene.u(19.))
                .whitespace_nowrap()
                .text_color(scene.ui.text_muted_color)
                .child(div().pb(scene.u(5.)).child(file))
                .children(lines),
        )
}

fn written(scene: &Scene, before: &'static str, key: &'static str, after: &'static str) -> Div {
    div()
        .flex()
        .child(before)
        .child(div().text_color(scene.ui.accent_color).child(key))
        .child(after)
}

impl Route {
    fn source_card(&self, scene: &Scene, height: f32) -> Div {
        let badge = gpui::size(scene.u(20.), scene.u(16.));
        let others = self.origin.others;
        let title = div()
            .child(crate::pane_group::sized_badge(None, scene.light, badge))
            .child(self.origin.name)
            .when(others > 0, |title| {
                title.child(
                    div()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(scene.ui.text_muted_color)
                        .child(format!("+{others}")),
                )
            });
        let lines =
            sample(self.origin.name).map(|line| written(scene, line.before, line.key, line.after));
        card(scene, height, title, self.origin.file.clone(), lines).left(scene.u(CARD_SIDE))
    }

    fn paneflow_card(&self, scene: &Scene, height: f32) -> Div {
        let badge = gpui::size(scene.u(20.), scene.u(16.));
        let title = div()
            .child(crate::pane_group::paneflow_badge(scene.light, badge))
            .child("Paneflow");
        let lines = sample(self.origin.name).map(|line| written(scene, "bind(", line.becomes, ")"));
        card(scene, height, title, "init.lua".into(), lines).right(scene.u(CARD_SIDE))
    }

    fn dots(&self, scene: &Scene, height: f32, now: Instant) -> Vec<Div> {
        let shift = if self.is_flowing(now) {
            phase(now.duration_since(self.since)) * DOT_GAP
        } else {
            DOT_GAP / 2.
        };
        let start = CARD_SIDE + CARD_WIDTH;
        let end = WIDTH - start;
        let count = ((end - start) / DOT_GAP) as usize;
        (0..count)
            .map(|index| start + index as f32 * DOT_GAP + shift)
            .filter(|at| (WIDTH / 2. - at).abs() > HUB / 2.)
            .map(|at| {
                div()
                    .absolute()
                    .left(scene.u(at - DOT / 2.))
                    .top(scene.u((height - DOT) / 2.))
                    .size(scene.u(DOT))
                    .rounded_full()
                    .bg(gpui::white())
            })
            .collect()
    }

    fn mark(scene: &Scene, agent: Option<TerminalAgent>, share: f32) -> Div {
        let scale = MARK_REST + (1. - MARK_REST) * share;
        let mark = match agent {
            Some(agent) => crate::pane_group::sized_badge(
                Some(agent),
                scene.light,
                gpui::size(scene.u(MARK.width * scale), scene.u(MARK.height * scale)),
            ),
            None => svg()
                .flex_none()
                .size(scene.u(26. * scale))
                .path(ARROW_RIGHT)
                .text_color(scene.ui.text_color)
                .into_any_element(),
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .opacity(share)
            .child(mark)
    }

    fn hub(&self, scene: &Scene, height: f32, share: f32) -> Div {
        div()
            .absolute()
            .left(scene.u((WIDTH - HUB) / 2.))
            .top(scene.u((height - HUB) / 2.))
            .size(scene.u(HUB))
            .rounded_full()
            .bg(if scene.light {
                gpui::white()
            } else {
                lerp_color(scene.ui.surface_color, scene.ui.text_color, 0.08)
            })
            .shadow(elevation(scene))
            .when(share < 1., |hub| {
                hub.child(Self::mark(scene, self.swap.from, 1. - share))
            })
            .child(Self::mark(scene, self.swap.to, share))
            .when(self.activity == Activity::Migrated, |hub| {
                hub.child(
                    artwork::installed_mark(scene.light)
                        .absolute()
                        .right(px(-1.))
                        .bottom(px(-1.)),
                )
            })
    }
}

impl Render for Route {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.drawn = now;
        let share = self.swap.share(now);
        if share < 1. {
            window.request_animation_frame();
        }
        let scene = Scene::of(self.look, window);
        let height = self.look.height();
        self.sky
            .frame(&scene)
            .child(self.source_card(&scene, height))
            .child(self.paneflow_card(&scene, height))
            .children(self.dots(&scene, height, now))
            .child(self.hub(&scene, height, share))
            .child(scene.outline(RADIUS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_terminal_shows_its_own_file_and_three_bindings_that_fit() {
        for name in [
            "Windows Terminal",
            "WezTerm",
            "Alacritty",
            "Ghostty",
            "kitty",
            "tmux",
            "Zellij",
        ] {
            for line in sample(name) {
                let written = [line.before, line.key, line.after].concat();
                assert!(written.len() <= 25, "{name}: {written}");
                assert!(line.becomes.len() + "bind()".len() <= 25, "{name}");
            }
        }
        let origin = Origin::of("kitty", Some(Path::new("kitty/kitty.conf")), 1);
        assert_eq!(origin.file, SharedString::from("kitty.conf"));
    }

    #[test]
    fn a_new_choice_swaps_the_mark_and_reduced_motion_shows_it_at_once() {
        let now = Instant::now();
        let agent = |name| TerminalAgent::from_binary(name);
        let mut swap = Swap {
            from: None,
            to: agent("claude"),
            started: None,
        };
        assert_eq!(swap.share(now), 1.);
        assert!(!swap.follow(agent("claude"), now, false));
        assert!(swap.follow(agent("codex"), now, false));
        let midway = swap.share(now + SWAP / 4);
        assert!(midway > 0. && midway < 1.);
        assert_eq!(swap.share(now + SWAP), 1.);
        assert!(swap.follow(agent("pi"), now, true));
        assert_eq!(swap.share(now), 1.);
    }

    #[test]
    fn the_dots_rest_after_a_choice_and_run_while_the_agent_works() {
        let long = GREETING * 100;
        assert!(flows(Activity::Choosing, Duration::ZERO, false));
        assert!(!flows(Activity::Choosing, GREETING, false));
        assert!(flows(Activity::Running, long, false));
        assert!(!flows(Activity::Running, long, true));
        assert!(!flows(Activity::Halted, Duration::ZERO, false));
        assert!(!flows(Activity::Migrated, Duration::ZERO, false));
    }
}
