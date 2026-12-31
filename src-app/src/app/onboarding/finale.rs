use std::time::{Duration, Instant};

use gpui::{
    Context, Div, IntoElement, ParentElement, Render, Styled, Task, Window, div, prelude::*, px,
};

use crate::ui_primitives::ease_out_cubic;

use super::demo::{Arrival, Look, RADIUS, Raster, Scene, WIDTH};
use super::parts::settle;

pub(super) const HEIGHT: f32 = 244.;
pub(super) const HEIGHT_MIN: f32 = 160.;

const TILE_RATIO: f32 = 120. / 94.;
const TILE_DELAY: Duration = Duration::from_millis(80);
const TILE_STAGGER: Duration = Duration::from_millis(40);
const TILE_FLIGHT: Duration = Duration::from_millis(600);
const TILE_MARGIN: f32 = 26.;
const ICON: f32 = 146.;
const ICON_MARGIN: f32 = 80.;
const ICON_LANDING: Duration = Duration::from_millis(500);
const ICON_FROM: f32 = 1.12;
const HALO_DELAY: Duration = Duration::from_millis(300);
const HALO_SPREAD: Duration = Duration::from_secs(1);
const HALO_FROM: f32 = 0.6;
const ENTRANCE: Duration = Duration::from_millis(1300);

struct Halo {
    radius: f32,
    edge: f32,
    fill: f32,
}

const HALOS: [Halo; 3] = [
    Halo {
        radius: 196.,
        edge: 0.22,
        fill: 0.05,
    },
    Halo {
        radius: 142.,
        edge: 0.32,
        fill: 0.07,
    },
    Halo {
        radius: 92.,
        edge: 0.5,
        fill: 0.12,
    },
];

struct Tile {
    name: &'static str,
    left: f32,
    top: f32,
    height: f32,
    tilt: f32,
    drift: (f32, f32),
}

impl Tile {
    fn width(&self) -> f32 {
        self.height * TILE_RATIO
    }
}

const TILES: [Tile; 6] = [
    Tile {
        name: "claude-code",
        left: 74.,
        top: 54.,
        height: 38.,
        tilt: -10.,
        drift: (60., 40.),
    },
    Tile {
        name: "codex",
        left: 52.,
        top: 150.,
        height: 30.,
        tilt: -6.,
        drift: (70., 10.),
    },
    Tile {
        name: "goose",
        left: 424.,
        top: 150.,
        height: 32.,
        tilt: 7.,
        drift: (-70., 10.),
    },
    Tile {
        name: "grok",
        left: 408.,
        top: 50.,
        height: 36.,
        tilt: 9.,
        drift: (-60., 40.),
    },
    Tile {
        name: "opencode",
        left: 150.,
        top: 196.,
        height: 24.,
        tilt: -4.,
        drift: (40., -20.),
    },
    Tile {
        name: "gemini",
        left: 360.,
        top: 202.,
        height: 24.,
        tilt: 5.,
        drift: (-40., -20.),
    },
];

fn share(elapsed: Duration, delay: Duration, span: Duration) -> f32 {
    (elapsed.saturating_sub(delay).as_secs_f32() / span.as_secs_f32()).min(1.)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Moment {
    icon: f32,
    halos: f32,
    tiles: [f32; TILES.len()],
}

impl Moment {
    const LANDED: Self = Self {
        icon: 1.,
        halos: 1.,
        tiles: [1.; TILES.len()],
    };

    fn at(elapsed: Option<Duration>) -> Self {
        let Some(elapsed) = elapsed.filter(|elapsed| *elapsed < ENTRANCE) else {
            return Self::LANDED;
        };
        let glide = |delay, span| match share(elapsed, delay, span) {
            1. => 1.,
            0. => 0.,
            part => settle(part),
        };
        Self {
            icon: glide(Duration::ZERO, ICON_LANDING),
            halos: ease_out_cubic(share(elapsed, HALO_DELAY, HALO_SPREAD)),
            tiles: std::array::from_fn(|index| {
                glide(TILE_DELAY + TILE_STAGGER * index as u32, TILE_FLIGHT)
            }),
        }
    }
}

struct Cutout {
    size: gpui::Size<f32>,
    drawing: String,
}

fn cutout(
    href: &str,
    size: gpui::Size<f32>,
    margin: f32,
    tilt: f32,
    shadow: (f32, f32, f32),
) -> Cutout {
    let full = gpui::size(size.width + 2. * margin, size.height + 2. * margin);
    let (width, height) = (full.width, full.height);
    let (drop, blur, opacity) = shadow;
    let drawing = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><defs><filter id="shadow" filterUnits="userSpaceOnUse" x="0" y="0" width="{width}" height="{height}"><feDropShadow dx="0" dy="{drop}" stdDeviation="{blur}" flood-color="#141032" flood-opacity="{opacity}"/></filter></defs><g filter="url(#shadow)"><image href="{href}" x="{margin}" y="{margin}" width="{}" height="{}" transform="rotate({tilt} {} {})"/></g></svg>"##,
        size.width,
        size.height,
        width / 2.,
        height / 2.,
    );
    Cutout {
        size: full,
        drawing,
    }
}

fn icon_cutout() -> Cutout {
    cutout(
        crate::window_chrome::title_bar::APP_ICON_LARGE,
        gpui::size(ICON, ICON),
        ICON_MARGIN,
        0.,
        (12., 22., 0.34),
    )
}

fn tile_cutout(tile: &Tile, light: bool) -> Cutout {
    let tone = if light { "" } else { "-dark" };
    cutout(
        &format!("icons/tiles/{}{tone}.svg", tile.name),
        gpui::size(tile.width(), tile.height),
        TILE_MARGIN,
        tile.tilt,
        (4., 7., 0.26),
    )
}

#[derive(Default)]
struct Layers {
    sky: Raster,
    icon: Raster,
    tiles: [Raster; TILES.len()],
}

impl Layers {
    fn each(&mut self) -> impl Iterator<Item = &mut Raster> {
        [&mut self.sky, &mut self.icon]
            .into_iter()
            .chain(&mut self.tiles)
    }
}

pub(super) struct Finale {
    look: Look,
    arrival: Arrival,
    layers: Layers,
    drawing: Option<Task<()>>,
}

impl Finale {
    pub(super) fn new(look: Look, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            for layer in this.layers.each() {
                layer.release(cx);
            }
        })
        .detach();
        let mut this = Self {
            look,
            arrival: Arrival::default(),
            layers: Layers::default(),
            drawing: None,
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
                .background_spawn(async move {
                    let mut drawn = vec![look.rasterize(&look.over_the_sky(""))];
                    let cutouts = std::iter::once(icon_cutout())
                        .chain(TILES.iter().map(|tile| tile_cutout(tile, look.light)));
                    drawn.extend(cutouts.map(|cutout| {
                        look.rasterize_part(
                            &cutout.drawing,
                            cutout.size.map(|side| side * look.height() / HEIGHT),
                        )
                    }));
                    drawn
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.layers.sky.is_drawn() {
                    this.arrival.restart(Instant::now());
                }
                for (layer, drawn) in this.layers.each().zip(drawn) {
                    layer.replace(drawn, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn is_playing(&self) -> bool {
        Moment::at(self.arrival.elapsed(Instant::now())) != Moment::LANDED
    }
}

fn halo(scene: &Scene, left: f32, halo: &Halo, spread: f32) -> Div {
    let radius = halo.radius * (HALO_FROM + (1. - HALO_FROM) * spread);
    div()
        .absolute()
        .left(px(left) + scene.u(WIDTH / 2. - radius))
        .top(scene.u(HEIGHT / 2. - radius))
        .size(scene.u(2. * radius))
        .rounded_full()
        .border_1()
        .border_color(gpui::white().opacity(halo.edge))
        .bg(gpui::white().opacity(halo.fill))
        .opacity(spread)
}

fn placed(scene: &Scene, raster: &Raster, center: (f32, f32), size: gpui::Size<f32>) -> Div {
    div()
        .absolute()
        .left(scene.u(center.0 - size.width / 2.))
        .top(scene.u(center.1 - size.height / 2.))
        .w(scene.u(size.width))
        .h(scene.u(size.height))
        .children(raster.layer())
}

impl Render for Finale {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let moment = Moment::at(self.arrival.elapsed(Instant::now()));
        if moment != Moment::LANDED {
            window.request_animation_frame();
        }
        let full = Scene::of(self.look, window);
        let shrink = self.look.height() / HEIGHT;
        let scene = full.zoomed(shrink);
        let margin = (WIDTH / shrink - WIDTH) / 2.;
        let left = f32::from(scene.u(margin));
        let Layers { sky, icon, tiles } = &self.layers;
        let is_drawn = sky.is_drawn();
        sky.frame(&full)
            .when(is_drawn, |frame| {
                let zoom = ICON_FROM + (1. - ICON_FROM) * moment.icon;
                let icon_side = (ICON + 2. * ICON_MARGIN) * zoom;
                frame
                    .children(
                        HALOS
                            .iter()
                            .map(|ring| halo(&scene, left, ring, moment.halos)),
                    )
                    .children(TILES.iter().zip(tiles).zip(moment.tiles).map(
                        |((tile, raster), landed)| {
                            let away = 1. - landed;
                            let center = (
                                margin + tile.left + tile.width() / 2. + tile.drift.0 * away,
                                tile.top + tile.height / 2. + tile.drift.1 * away,
                            );
                            let size = gpui::size(
                                tile.width() + 2. * TILE_MARGIN,
                                tile.height + 2. * TILE_MARGIN,
                            );
                            placed(&scene, raster, center, size).opacity(landed)
                        },
                    ))
                    .child(
                        placed(
                            &scene,
                            icon,
                            (margin + WIDTH / 2., HEIGHT / 2.),
                            gpui::size(icon_side, icon_side),
                        )
                        .opacity(moment.icon),
                    )
            })
            .child(full.outline(RADIUS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_config::schema::InterfaceStyle;

    #[test]
    fn everything_starts_away_and_lands_for_good() {
        let start = Moment::at(Some(Duration::ZERO));
        assert_eq!((start.icon, start.halos), (0., 0.));
        assert_eq!(start.tiles, [0.; TILES.len()]);
        let last_tile = TILE_DELAY + TILE_STAGGER * (TILES.len() as u32 - 1) + TILE_FLIGHT;
        assert!(last_tile <= ENTRANCE && HALO_DELAY + HALO_SPREAD <= ENTRANCE);
        assert_eq!(Moment::at(Some(ENTRANCE)), Moment::LANDED);
        assert_eq!(Moment::at(None), Moment::LANDED);
    }

    #[test]
    fn every_cutout_is_drawn_whole_with_its_shadow() {
        for light in [true, false] {
            let look = Look {
                light,
                shape: InterfaceStyle::Rounded,
                device: (540, 244),
            };
            for cutout in std::iter::once(icon_cutout())
                .chain(TILES.iter().map(|tile| tile_cutout(tile, light)))
            {
                let image = look
                    .rasterize_part(&cutout.drawing, cutout.size)
                    .expect("a drawing");
                let (width, height) = (
                    image.size(0).width.0 as usize,
                    image.size(0).height.0 as usize,
                );
                let pixels = image.as_bytes(0).expect("one frame");
                let alpha = |x: usize, y: usize| pixels[(y * width + x) * 4 + 3];
                assert_eq!(alpha(width / 2, height / 2), 255);
                let edge = (0..width)
                    .flat_map(|x| [alpha(x, 0), alpha(x, height - 1)])
                    .chain((0..height).flat_map(|y| [alpha(0, y), alpha(width - 1, y)]));
                assert!(edge.max() <= Some(2), "a shadow is cut");
            }
        }
    }
}
