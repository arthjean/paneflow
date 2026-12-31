use std::time::{Duration, Instant};

use gpui::{
    BoxShadow, ClickEvent, Context, Div, FontWeight, Hsla, IntoElement, ParentElement, Render,
    Styled, Task, Window, div, prelude::*, px, svg,
};

use crate::agent_launcher::TerminalAgent;
use crate::ui_primitives::{AccessibleControlExt as _, ease_out_cubic, lerp_color};

use super::demo::{Arrival, Look, RADIUS, Raster, Scene, WIDTH};

pub(super) const HEIGHT: f32 = 300.;
pub(super) const HEIGHT_MIN: f32 = 200.;

const LINE_FADE: Duration = Duration::from_millis(300);
const LINE_DELAYS: [Duration; 5] = [
    Duration::from_millis(600),
    Duration::from_millis(1200),
    Duration::from_millis(1800),
    Duration::from_millis(2600),
    Duration::from_millis(3300),
];
const REPLAY_HEIGHT: f32 = 28.;
const REPLAY_NAMED_FROM: f32 = 400.;
const REPLAY: &str = "icons/refresh.svg";

struct Screen {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    radius: f32,
    session_width: f32,
}

const MONITOR: Screen = Screen {
    left: 42.,
    top: 26.,
    width: 332.,
    height: 204.,
    radius: 8.,
    session_width: 384.,
};
const LAPTOP: Screen = Screen {
    left: 307.,
    top: 139.5,
    width: 186.,
    height: 118.5,
    radius: 6.,
    session_width: 338.,
};

fn shown(elapsed: Duration) -> [f32; 5] {
    LINE_DELAYS.map(|delay| {
        let share = elapsed.saturating_sub(delay).as_secs_f32() / LINE_FADE.as_secs_f32();
        ease_out_cubic(share.min(1.))
    })
}

fn played(elapsed: Option<Duration>) -> ([f32; 5], Option<Duration>) {
    let Some(elapsed) = elapsed else {
        return ([1.; 5], None);
    };
    let next_change = LINE_DELAYS
        .iter()
        .find(|delay| elapsed < **delay + LINE_FADE)
        .map(|delay| delay.saturating_sub(elapsed));
    (shown(elapsed), next_change)
}

pub(super) struct Computers {
    look: Look,
    arrival: Arrival,
    layers: [Raster; 3],
    drawing: Option<Task<()>>,
    waiting: Option<Task<()>>,
}

fn drawings(look: Look) -> [String; 3] {
    let tone = if look.light { "light" } else { "dark" };
    let scale = look.height() / HEIGHT;
    let left = (WIDTH - WIDTH * scale) / 2.;
    let hardware = |name: &str| {
        format!(
            r##"<image href="icons/onboarding/{name}-{tone}.svg" x="{left}" y="0" width="{}" height="{}"/>"##,
            WIDTH * scale,
            HEIGHT * scale,
        )
    };
    [
        look.over_the_sky(&hardware("monitor")),
        look.alone(&hardware("laptop")),
        look.alone(&hardware("laptop-glare")),
    ]
}

impl Computers {
    pub(super) fn new(look: Look, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            for layer in &mut this.layers {
                layer.release(cx);
            }
        })
        .detach();
        let mut this = Self {
            look,
            arrival: Arrival::default(),
            layers: Default::default(),
            drawing: None,
            waiting: None,
        };
        this.draw(cx);
        this
    }

    pub(super) fn follow(&mut self, look: Look, is_on_screen: bool, cx: &mut Context<Self>) {
        let arrives = self.arrival.follow(
            is_on_screen,
            Instant::now(),
            crate::ui_primitives::reduce_motion(),
        );
        if self.look != look {
            self.look = look;
            self.draw(cx);
        } else if arrives {
            cx.notify();
        }
    }

    fn draw(&mut self, cx: &mut Context<Self>) {
        let look = self.look;
        self.drawing = Some(cx.spawn(async move |this, cx| {
            let drawn = cx
                .background_spawn(
                    async move { drawings(look).map(|drawing| look.rasterize(&drawing)) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                for (layer, drawn) in this.layers.iter_mut().zip(drawn) {
                    layer.replace(drawn, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn replay(&mut self, cx: &mut Context<Self>) {
        self.arrival.play(Instant::now());
        cx.notify();
    }

    fn replay_button(&self, scene: &Scene, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rest = scene.pane_color();
        let hovered = lerp_color(rest, scene.ui.text_color, 0.06);
        let is_named = f32::from(scene.u(WIDTH)) >= REPLAY_NAMED_FROM;
        div()
            .id("onboarding-replay")
            .debug_selector(|| "onboarding-replay".into())
            .role(gpui::Role::Button)
            .aria_label("Play again")
            .absolute()
            .top(px(14.))
            .right(px(14.))
            .h(px(REPLAY_HEIGHT))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .map(|button| {
                if is_named {
                    button
                        .pl(px(10.))
                        .pr(px(12.))
                        .child(replay_icon(scene))
                        .child("Play again")
                } else {
                    button.w(px(REPLAY_HEIGHT)).child(replay_icon(scene))
                }
            })
            .bg(rest)
            .hover(move |style| style.bg(hovered))
            .shadow(vec![
                scene.ring(),
                BoxShadow::new(px(0.), px(2.), gpui::rgb(0x141032).alpha(0.14).into())
                    .blur_radius(px(6.)),
            ])
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(scene.ui.text_color)
            .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| this.replay(cx)))
    }

    #[cfg(test)]
    pub(super) fn is_playing(&self) -> bool {
        played(self.arrival.elapsed(Instant::now())).1.is_some()
    }

    #[cfg(test)]
    pub(super) fn end_playback(&mut self) {
        self.arrival.end();
    }
}

fn replay_icon(scene: &Scene) -> impl IntoElement + use<> {
    svg()
        .flex_none()
        .size(px(13.))
        .path(REPLAY)
        .text_color(scene.ui.text_color)
}

fn change(scene: &Scene, text: &'static str, ink: Hsla, wash: Hsla) -> Div {
    div().px(scene.u(5.)).bg(wash).text_color(ink).child(text)
}

fn result(scene: &Scene, name: &'static str) -> Div {
    div()
        .flex()
        .child(
            div()
                .w(scene.u(56.))
                .text_color(scene.ui.text_muted_color)
                .child(name),
        )
        .child(div().text_color(scene.ui.added_color).child("ok"))
}

fn session(scene: &Scene, height: f32, width: f32, lines: [f32; 5]) -> Div {
    let ui = &scene.ui;
    let block = |line: usize| {
        div()
            .relative()
            .top(scene.u(4. * (1. - lines[line])))
            .opacity(lines[line])
    };
    let agent = scene
        .pane(TerminalAgent::from_runtime_id("claude-code"), "Claude Code")
        .flex_none()
        .h_full()
        .child(
            scene
                .lines()
                .whitespace_nowrap()
                .child(scene.prompt("> Fix the login test"))
                .child(
                    block(0)
                        .mt(scene.u(7.))
                        .text_color(ui.text_muted_color)
                        .child("Reading the test"),
                )
                .child(
                    block(1)
                        .text_color(ui.text_muted_color)
                        .child("Editing login.rs"),
                )
                .child(
                    block(2)
                        .mt(scene.u(7.))
                        .mx(scene.u(-5.))
                        .child(change(
                            scene,
                            "- token.is_some()",
                            ui.deleted_color,
                            ui.deleted_color.alpha(0.13),
                        ))
                        .child(change(
                            scene,
                            "+ token.is_valid()",
                            ui.added_color,
                            ui.added_color.alpha(0.13),
                        )),
                )
                .child(block(4).mt(scene.u(7.)).child("The test passes")),
        );
    let terminal = scene.pane(None, "Terminal").flex_none().h_full().child(
        scene
            .lines()
            .whitespace_nowrap()
            .child(scene.prompt("$ cargo test"))
            .child(
                block(3)
                    .mt(scene.u(7.))
                    .child(result(scene, "login"))
                    .child(result(scene, "logout")),
            )
            .child(block(4).mt(scene.u(7.)).child("2 passed")),
    );
    let (inset, gap) = if scene.rounded { (6., 6.) } else { (0., 1.) };
    let room = width - 2. * inset - gap;
    let agent_width = room * 0.55;
    let line = lerp_color(ui.background, ui.foreground, 0.18);
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(scene.title_bar("Fix the login"))
        .child(
            div()
                .mx(scene.u(inset))
                .h(scene.u(height - super::demo::TITLE_BAR - inset))
                .flex()
                .justify_between()
                .when(!scene.rounded, |body| body.bg(line))
                .child(agent.w(scene.u(agent_width)))
                .child(terminal.w(scene.u(room - agent_width))),
        )
}

fn screen(scene: &Scene, screen: &Screen, left: f32, lines: [f32; 5]) -> Div {
    let zoom = screen.width / screen.session_width;
    let inner = scene.zoomed(zoom);
    div()
        .absolute()
        .left(px(left) + scene.u(screen.left))
        .top(scene.u(screen.top))
        .w(scene.u(screen.width))
        .h(scene.u(screen.height))
        .overflow_hidden()
        .rounded(scene.u(if scene.rounded {
            screen.radius
        } else {
            screen.radius / 2.
        }))
        .bg(scene.ui.surface_color)
        .child(session(
            &inner,
            screen.height / zoom,
            screen.session_width,
            lines,
        ))
}

impl Render for Computers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (lines, next_change) = played(self.arrival.elapsed(Instant::now()));
        self.waiting = None;
        match next_change {
            Some(Duration::ZERO) => window.request_animation_frame(),
            Some(delay) => {
                self.waiting = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }));
            }
            None => {}
        }
        let full = Scene::of(self.look, window);
        let shrink = self.look.height() / HEIGHT;
        let scene = full.zoomed(shrink);
        let left = f32::from(full.u((WIDTH - WIDTH * shrink) / 2.));
        let [back, laptop, glare] = &self.layers;
        let is_drawn = back.is_drawn();
        back.frame(&full)
            .when(is_drawn, |frame| {
                frame
                    .child(screen(&scene, &MONITOR, left, lines))
                    .children(laptop.layer())
                    .child(screen(&scene, &LAPTOP, left, lines))
                    .children(glare.layer())
            })
            .child(full.outline(RADIUS))
            .when(!crate::ui_primitives::reduce_motion(), |frame| {
                frame.child(self.replay_button(&full, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_config::schema::InterfaceStyle;

    #[test]
    fn the_session_plays_on_arrival_and_rests_complete() {
        let now = Instant::now();
        let mut arrival = Arrival::default();
        assert!(!arrival.follow(false, now, false));
        assert!(arrival.follow(true, now, false));
        let after = |arrival: &Arrival, delay| played(arrival.elapsed(now + delay));
        assert_eq!(
            after(&arrival, Duration::ZERO),
            ([0.; 5], Some(LINE_DELAYS[0]))
        );
        let (midway, next_change) = after(&arrival, Duration::from_millis(2000));
        assert_eq!(next_change, Some(Duration::ZERO));
        assert!(midway[1] == 1. && midway[2] < 1. && midway[3] == 0.);
        assert_eq!(
            after(&arrival, Duration::from_millis(2200)),
            ([1., 1., 1., 0., 0.], Some(Duration::from_millis(400)))
        );
        let end = LINE_DELAYS[4] + LINE_FADE;
        assert_eq!(after(&arrival, end), ([1.; 5], None));
        assert!(!arrival.follow(true, now + end, false));

        let mut arrival = Arrival::default();
        assert!(arrival.follow(true, now, true));
        assert_eq!(after(&arrival, Duration::ZERO), ([1.; 5], None));
    }

    #[test]
    fn each_computer_is_drawn_under_its_screen_in_both_appearances() {
        for light in [true, false] {
            for height in [300, 200] {
                let look = Look {
                    light,
                    shape: InterfaceStyle::Rounded,
                    device: (540, height),
                };
                let layers = drawings(look).map(|drawing| {
                    let image = look.rasterize(&drawing).expect("a drawing");
                    image.as_bytes(0).expect("one frame").to_vec()
                });
                let shrink = height as f32 / HEIGHT;
                let alpha = |layer: usize, x: f32, y: f32| {
                    let x = ((WIDTH - WIDTH * shrink) / 2. + x * shrink) as usize;
                    let y = (y * shrink) as usize;
                    layers[layer][(y * WIDTH as usize + x) * 4 + 3]
                };
                let center = |screen: &Screen| {
                    (
                        screen.left + screen.width / 2.,
                        screen.top + screen.height / 2.,
                    )
                };
                let (x, y) = center(&LAPTOP);
                assert_eq!(alpha(1, x, y), 255, "the laptop hides the monitor");
                assert_eq!(alpha(1, MONITOR.left + 20., MONITOR.top + 20.), 0);
                assert_eq!(alpha(0, x, y), 255, "the sky fills the scene");
                let bright = LAPTOP.left + LAPTOP.width * 0.8;
                assert!(alpha(2, bright, LAPTOP.top + 8.) > 0, "the glass shines");
                assert_eq!(alpha(2, LAPTOP.left + 10., y), 0);
            }
        }
    }
}
