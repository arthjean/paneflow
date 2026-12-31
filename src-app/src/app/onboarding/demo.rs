use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, BoxShadow, Context, Corners, Div, FontWeight, HighlightStyle, Hsla, IntoElement,
    ParentElement, Pixels, Render, RenderImage, Styled, StyledText, Task, Window, canvas, div,
    prelude::*, px,
};
use paneflow_config::schema::InterfaceStyle;

use crate::agent_launcher::TerminalAgent;
use crate::theme::{ColorPalette, PaletteAppearance};
use crate::ui_primitives::{ease_out_cubic, lerp_color};

use super::parts::settle;

pub(super) const WIDTH: f32 = 540.;
pub(super) const HEIGHT: f32 = 300.;
pub(super) const HEIGHT_MIN: f32 = 200.;
pub(super) const RADIUS: f32 = 14.;

const WINDOW_SIDE: f32 = 34.;
const WINDOW_TOP: f32 = 30.;
const WINDOW_BLEED: f32 = 14.;
pub(super) const TITLE_BAR: f32 = 34.;
const RIGHT_SHARE: f32 = 0.46;
const LOW_SHARE: f32 = 0.47;

const SPLIT: Duration = Duration::from_millis(420);
const LOW_DELAY: Duration = Duration::from_millis(340);
const PANE_FADE: Duration = Duration::from_millis(200);
const LINE_FADE: Duration = Duration::from_millis(250);
const LINE_DELAYS: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(540),
    Duration::from_millis(900),
];

pub(super) fn size_in(width: f32, room: Option<f32>, least: f32, full: f32) -> gpui::Size<f32> {
    let scale = width / WIDTH;
    let height = room.map_or(full, |room| (room / scale).clamp(least, full) * scale);
    gpui::size(width, height.min(full * scale).round())
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Moment {
    right: f32,
    right_fade: f32,
    low: f32,
    low_fade: f32,
    lines: [f32; 3],
}

impl Moment {
    const BEFORE: Self = Self {
        right: 0.,
        right_fade: 0.,
        low: 0.,
        low_fade: 0.,
        lines: [0.; 3],
    };
    const AFTER: Self = Self {
        right: 1.,
        right_fade: 1.,
        low: 1.,
        low_fade: 1.,
        lines: [1.; 3],
    };

    fn at(elapsed: Duration) -> Self {
        let share = |delay: Duration, span: Duration| {
            (elapsed.saturating_sub(delay).as_secs_f32() / span.as_secs_f32()).min(1.)
        };
        let split = |delay| match share(delay, SPLIT) {
            1. => 1.,
            0. => 0.,
            part => settle(part),
        };
        Self {
            right: split(Duration::ZERO),
            right_fade: ease_out_cubic(share(Duration::ZERO, PANE_FADE)),
            low: split(LOW_DELAY),
            low_fade: ease_out_cubic(share(LOW_DELAY, PANE_FADE)),
            lines: LINE_DELAYS.map(|delay| ease_out_cubic(share(delay, LINE_FADE))),
        }
    }
}

#[derive(Default)]
struct Playback {
    installed: Option<bool>,
    started: Option<Instant>,
}

impl Playback {
    fn follow(&mut self, installed: bool, now: Instant, instantly: bool) -> bool {
        if self.installed == Some(installed) {
            return false;
        }
        let watched = self.installed == Some(false);
        self.started = (installed && watched && !instantly).then_some(now);
        self.installed = Some(installed);
        true
    }

    fn at(&self, now: Instant) -> (Moment, bool) {
        if self.installed != Some(true) {
            return (Moment::BEFORE, false);
        }
        let moment = self.started.map_or(Moment::AFTER, |started| {
            Moment::at(now.duration_since(started))
        });
        (moment, moment != Moment::AFTER)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Look {
    pub(super) light: bool,
    pub(super) shape: InterfaceStyle,
    pub(super) device: (u32, u32),
}

impl Look {
    pub(super) fn height(self) -> f32 {
        self.device.1 as f32 * WIDTH / self.device.0.max(1) as f32
    }

    pub(super) fn rasterize(self, drawing: &str) -> Option<Arc<RenderImage>> {
        let (width, height) = self.device;
        crate::device_svg::rasterize_source(drawing, width, height)
    }

    pub(super) fn rasterize_part(
        self,
        drawing: &str,
        size: gpui::Size<f32>,
    ) -> Option<Arc<RenderImage>> {
        let device = |side: f32| (side * self.device.0 as f32 / WIDTH).round().max(1.) as u32;
        crate::device_svg::rasterize_source(drawing, device(size.width), device(size.height))
    }

    pub(super) fn alone(self, shapes: &str) -> String {
        let height = self.height();
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" viewBox="0 0 {WIDTH} {height}"><defs><clipPath id="card"><rect width="{WIDTH}" height="{height}" rx="{RADIUS}"/></clipPath></defs><g clip-path="url(#card)">{shapes}</g></svg>"##
        )
    }

    pub(super) fn over_the_sky(self, shapes: &str) -> String {
        let height = self.height();
        let sky = if self.light {
            "icons/onboarding/sky-day.webp"
        } else {
            "icons/onboarding/sky-night.webp"
        };
        self.alone(&format!(
            r##"<image href="{sky}" width="{WIDTH}" height="{height}" preserveAspectRatio="xMidYMid slice"/>{shapes}"##
        ))
    }
}

#[derive(Default)]
pub(super) struct Raster(Option<Arc<RenderImage>>);

impl Raster {
    pub(super) fn is_drawn(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn replace(&mut self, drawn: Option<Arc<RenderImage>>, cx: &mut App) {
        if let Some(next) = drawn
            && let Some(old) = self.0.replace(next)
        {
            cx.drop_image(old, None);
        }
    }

    pub(super) fn release(&mut self, cx: &mut App) {
        if let Some(image) = self.0.take() {
            cx.drop_image(image, None);
        }
    }

    pub(super) fn layer(&self) -> Option<impl IntoElement + use<>> {
        self.0.clone().map(|image| {
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let scale_factor = window.scale_factor();
                    let (mut placed, width, height) =
                        crate::device_svg::snap_to_device(bounds, scale_factor);
                    let drawn = image.size(0);
                    if drawn.width.0.abs_diff(width as i32) <= 1
                        && drawn.height.0.abs_diff(height as i32) <= 1
                    {
                        placed.size = drawn.map(|side| px(side.0 as f32 / scale_factor));
                    }
                    if let Err(error) =
                        window.paint_image(placed, placed, Corners::default(), image, 0, false)
                    {
                        log::warn!("onboarding scene: {error:#}");
                    }
                },
            )
            .absolute()
            .inset_0()
        })
    }

    pub(super) fn frame(&self, scene: &Scene) -> Div {
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(scene.u(RADIUS))
            .when(self.0.is_none(), |frame| {
                frame.bg(scene.ui.text_color.alpha(0.04))
            })
            .children(self.layer())
    }
}

#[derive(Default)]
pub(super) struct Arrival {
    is_on_screen: bool,
    started: Option<Instant>,
}

impl Arrival {
    pub(super) fn follow(&mut self, is_on_screen: bool, now: Instant, instantly: bool) -> bool {
        let arrives = is_on_screen && !self.is_on_screen;
        self.is_on_screen = is_on_screen;
        if arrives {
            self.started = (!instantly).then_some(now);
        }
        arrives
    }

    pub(super) fn elapsed(&self, now: Instant) -> Option<Duration> {
        self.started.map(|started| now.duration_since(started))
    }

    pub(super) fn play(&mut self, now: Instant) {
        self.started = Some(now);
    }

    pub(super) fn restart(&mut self, now: Instant) {
        if self.started.is_some() {
            self.started = Some(now);
        }
    }

    #[cfg(test)]
    pub(super) fn end(&mut self) {
        self.started = None;
    }
}

pub(super) struct Demo {
    playback: Playback,
    look: Look,
    sky: Raster,
    drawing: Option<Task<()>>,
}

impl Demo {
    pub(super) fn new(look: Look, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.sky.release(cx)).detach();
        let mut this = Self {
            playback: Playback::default(),
            look,
            sky: Raster::default(),
            drawing: None,
        };
        this.draw(cx);
        this
    }

    pub(super) fn follow(&mut self, look: Look, installed: Option<bool>, cx: &mut Context<Self>) {
        let turned = installed.is_some_and(|installed| {
            self.playback.follow(
                installed,
                Instant::now(),
                crate::ui_primitives::reduce_motion(),
            )
        });
        if self.look != look {
            self.look = look;
            self.draw(cx);
        } else if turned {
            cx.notify();
        }
    }

    fn draw(&mut self, cx: &mut Context<Self>) {
        let look = self.look;
        self.drawing = Some(cx.spawn(async move |this, cx| {
            let drawn = cx
                .background_spawn(async move { look.rasterize(&backdrop(look)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.sky.replace(drawn, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn shows_the_split(&self) -> bool {
        self.playback.at(Instant::now()).0 != Moment::BEFORE
    }
}

fn frame_radius(shape: InterfaceStyle) -> f32 {
    match shape {
        InterfaceStyle::Rounded => 14.,
        InterfaceStyle::Classic => 7.,
    }
}

fn backdrop(look: Look) -> String {
    let height = look.height().round();
    let radius = frame_radius(look.shape);
    let shadow = |drop: f32, filter: &str, opacity: f32| {
        format!(
            r##"<rect x="{WINDOW_SIDE}" y="{}" width="{}" height="{height}" rx="{radius}" fill="#141032" opacity="{opacity}" filter="url(#{filter})"/>"##,
            WINDOW_TOP + drop,
            WIDTH - 2. * WINDOW_SIDE,
        )
    };
    let filters = r##"<defs><filter id="near" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="2"/></filter><filter id="far" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="20"/></filter></defs>"##;
    let shadows = shadow(18., "far", 0.28) + &shadow(2., "near", 0.12);
    look.over_the_sky(&format!("{filters}{shadows}"))
}

pub(super) struct Scene {
    pub(super) ui: ColorPalette,
    pub(super) light: bool,
    pub(super) rounded: bool,
    scale: f32,
}

impl Scene {
    pub(super) fn of(look: Look, window: &Window) -> Self {
        let ui = crate::theme::active_palette();
        Self {
            ui,
            light: ui.appearance == PaletteAppearance::Light,
            rounded: look.shape == InterfaceStyle::Rounded,
            scale: look.device.0 as f32 / window.scale_factor() / WIDTH,
        }
    }

    pub(super) fn zoomed(&self, by: f32) -> Self {
        Self {
            scale: self.scale * by,
            ..*self
        }
    }

    pub(super) fn outline(&self, radius: f32) -> Div {
        div()
            .absolute()
            .inset_0()
            .rounded(self.u(radius))
            .border_1()
            .border_color(self.edge())
    }

    pub(super) fn u(&self, value: f32) -> Pixels {
        px(value * self.scale)
    }

    fn edge(&self) -> Hsla {
        if self.light {
            gpui::black().opacity(0.1)
        } else {
            gpui::white().opacity(0.1)
        }
    }

    pub(super) fn ring(&self) -> BoxShadow {
        BoxShadow::new(px(0.), px(0.), self.edge()).spread_radius(px(1.))
    }

    pub(super) fn pane_color(&self) -> Hsla {
        if self.light {
            self.ui.background
        } else {
            lerp_color(self.ui.background, self.ui.foreground, 0.06)
        }
    }

    pub(super) fn pane(&self, agent: Option<TerminalAgent>, name: &'static str) -> Div {
        let badge = gpui::size(self.u(20.), self.u(16.));
        div()
            .flex_none()
            .overflow_hidden()
            .bg(self.pane_color())
            .when(self.rounded, |pane| {
                pane.rounded(self.u(8.)).shadow(vec![
                    self.ring(),
                    BoxShadow::new(px(0.), px(1.), gpui::black().opacity(0.05)).blur_radius(px(2.)),
                ])
            })
            .child(
                div()
                    .h(self.u(30.))
                    .px(self.u(11.))
                    .flex()
                    .items_center()
                    .gap(self.u(7.))
                    .child(crate::pane_group::sized_badge(agent, self.light, badge))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(self.u(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.ui.text_color)
                            .child(name),
                    ),
            )
    }

    pub(super) fn lines(&self) -> Div {
        div()
            .px(self.u(12.))
            .pt(self.u(2.))
            .font_family("Geist Mono")
            .text_size(self.u(11.5))
            .line_height(self.u(18.))
            .text_color(self.ui.text_color)
    }

    fn said(&self, text: &'static str, share: f32) -> Div {
        div()
            .relative()
            .top(self.u(4. * (1. - share)))
            .opacity(share)
            .child(text)
    }

    pub(super) fn prompt(&self, text: &'static str) -> StyledText {
        StyledText::new(text).with_highlights([(
            0..1,
            HighlightStyle {
                color: Some(self.ui.accent_color),
                ..Default::default()
            },
        )])
    }

    pub(super) fn title_bar(&self, session: &'static str) -> Div {
        div()
            .flex_none()
            .h(self.u(TITLE_BAR))
            .px(self.u(12.))
            .flex()
            .items_center()
            .gap(self.u(10.))
            .child(crate::pane_group::paneflow_badge(
                self.light,
                gpui::size(self.u(19.), self.u(15.)),
            ))
            .child(
                div()
                    .h(self.u(22.))
                    .px(self.u(12.))
                    .flex()
                    .items_center()
                    .rounded(self.u(if self.rounded { 11. } else { 5. }))
                    .bg(self.pane_color())
                    .text_size(self.u(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.ui.text_color)
                    .child(session),
            )
    }

    fn window(&self, height: f32, moment: Moment) -> Div {
        let (inset, gap) = if self.rounded { (6., 6.) } else { (0., 1.) };
        let width = WIDTH - 2. * WINDOW_SIDE;
        let tall = height - WINDOW_TOP + WINDOW_BLEED;
        let body = gpui::size(width - 2. * inset, tall - TITLE_BAR - inset);
        let right = body.width * RIGHT_SHARE * moment.right;
        let left = body.width - right - gap * moment.right;
        let low = body.height * LOW_SHARE * moment.low;
        let top = body.height - low - gap * moment.low;
        let agent = TerminalAgent::from_runtime_id;
        let first = self
            .pane(agent("claude-code"), "Claude Code")
            .w(self.u(left))
            .h_full()
            .child(
                self.lines()
                    .child(self.prompt("> Have Codex review this and run the tests"))
                    .child(
                        div()
                            .pt(self.u(10.))
                            .text_color(self.ui.text_muted_color)
                            .child(self.said("Opened Codex on the right", moment.lines[0]))
                            .child(self.said("Opened a terminal below it", moment.lines[1])),
                    )
                    .child(
                        div()
                            .pt(self.u(10.))
                            .child(self.said("Reading both now", moment.lines[2])),
                    ),
            );
        let second = self
            .pane(agent("codex"), "Codex")
            .w_full()
            .h(self.u(top))
            .child(
                self.lines()
                    .whitespace_nowrap()
                    .child("Reviewing the change"),
            );
        let third = self
            .pane(None, "Terminal")
            .w_full()
            .h(self.u(low))
            .opacity(moment.low_fade)
            .child(
                self.lines()
                    .whitespace_nowrap()
                    .child(self.prompt("$ cargo test")),
            );
        let line = lerp_color(self.ui.background, self.ui.foreground, 0.18);
        div()
            .absolute()
            .left(self.u(WINDOW_SIDE))
            .top(self.u(WINDOW_TOP))
            .w(self.u(width))
            .h(self.u(tall))
            .rounded(self.u(if self.rounded {
                frame_radius(InterfaceStyle::Rounded)
            } else {
                frame_radius(InterfaceStyle::Classic)
            }))
            .bg(self.ui.surface_color)
            .shadow(vec![self.ring()])
            .flex()
            .flex_col()
            .child(self.title_bar("Review the change"))
            .child(
                div()
                    .mx(self.u(inset))
                    .h(self.u(body.height))
                    .flex()
                    .justify_between()
                    .when(!self.rounded, |body| {
                        body.bg(line).border_t_1().border_color(line)
                    })
                    .child(first)
                    .when(right > 0., |body| {
                        body.child(
                            div()
                                .flex_none()
                                .w(self.u(right))
                                .h_full()
                                .opacity(moment.right_fade)
                                .flex()
                                .flex_col()
                                .justify_between()
                                .child(second)
                                .when(low > 0., |column| column.child(third)),
                        )
                    }),
            )
    }
}

impl Render for Demo {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (moment, moving) = self.playback.at(Instant::now());
        if moving {
            window.request_animation_frame();
        }
        let scene = Scene::of(self.look, window);
        self.sky
            .frame(&scene)
            .child(scene.window(self.look.height(), moment))
            .child(scene.outline(RADIUS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_split_plays_only_when_the_install_was_watched() {
        let now = Instant::now();
        let mut playback = Playback::default();
        assert_eq!(playback.at(now), (Moment::BEFORE, false));
        playback.follow(true, now, false);
        assert_eq!(playback.at(now), (Moment::AFTER, false));

        let mut playback = Playback::default();
        playback.follow(false, now, false);
        assert_eq!(playback.at(now), (Moment::BEFORE, false));
        playback.follow(true, now, false);
        let (midway, moving) = playback.at(now + Duration::from_millis(300));
        assert!(moving && midway.right > 0. && midway.low == 0.);
        let end = now + LINE_DELAYS[2] + LINE_FADE;
        assert_eq!(playback.at(end), (Moment::AFTER, false));

        let mut playback = Playback::default();
        playback.follow(false, now, true);
        playback.follow(true, now, true);
        assert_eq!(playback.at(now), (Moment::AFTER, false));
    }

    #[test]
    fn the_sky_follows_the_appearance_and_fits_the_card() {
        let look = |light| Look {
            light,
            shape: InterfaceStyle::Rounded,
            device: (WIDTH as u32, HEIGHT as u32),
        };
        let [day, night] = [true, false].map(|light| {
            look(light)
                .rasterize(&backdrop(look(light)))
                .expect("the backdrop is drawn")
                .as_bytes(0)
                .expect("one frame")
                .to_vec()
        });
        assert_ne!(day, night);
        assert_eq!(day[3], 0, "the corner stays clear");
    }

    #[test]
    fn a_short_page_shrinks_the_demo_before_it_scrolls() {
        assert_eq!(
            size_in(WIDTH, None, HEIGHT_MIN, HEIGHT),
            gpui::size(WIDTH, HEIGHT)
        );
        assert_eq!(
            size_in(WIDTH, Some(900.), HEIGHT_MIN, HEIGHT),
            gpui::size(WIDTH, HEIGHT)
        );
        assert_eq!(
            size_in(WIDTH, Some(240.), HEIGHT_MIN, HEIGHT),
            gpui::size(WIDTH, 240.)
        );
        assert_eq!(
            size_in(WIDTH, Some(90.), HEIGHT_MIN, HEIGHT),
            gpui::size(WIDTH, HEIGHT_MIN)
        );
        assert_eq!(
            size_in(270., None, HEIGHT_MIN, HEIGHT),
            gpui::size(270., 150.)
        );
    }
}
