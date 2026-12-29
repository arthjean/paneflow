use gpui::{
    AnyElement, Bounds, ContentMask, Corners, Hsla, IntoElement, Path, PathBuilder, Pixels, Rgba,
    Styled, Window, black, canvas, fill, linear_color_stop, linear_gradient, point, px, size,
    white,
};
use paneflow_config::schema::InterfaceStyle;

use super::CardShape;
use crate::theme::{ColorPalette, PaletteAppearance};
use crate::ui_primitives::interface_style::{self, Shape};
use crate::ui_primitives::{lerp_color, squircle::squircle_corners_stroke_path};

const EDGE_WIDTH: Pixels = px(1.);
const DARK_GLOW_FALLOFF: [(f32, f32); 6] = [
    (0., 0.5),
    (2., 0.31),
    (4., 0.16),
    (6., 0.067),
    (8., 0.023),
    (10., 0.),
];

pub(crate) fn pane_edge_color(theme: &ColorPalette) -> Hsla {
    let amount = match theme.appearance {
        PaletteAppearance::Light => 0.12,
        PaletteAppearance::Dark => 0.09,
    };
    let color = Rgba::from(lerp_color(theme.background, theme.foreground, amount));
    let channel = |value: f32| (value * 255.).round() / 255.;
    Hsla::from(Rgba {
        r: channel(color.r),
        g: channel(color.g),
        b: channel(color.b),
        a: 1.,
    })
}

#[derive(Clone, Copy)]
pub(crate) struct PaneAppearance {
    pub(super) style: InterfaceStyle,
    pub(super) glass: bool,
    pub(super) shape: CardShape,
    pub(super) light: bool,
    pub(super) floating: bool,
}

impl PaneAppearance {
    pub(crate) fn new(
        config: &paneflow_config::schema::PaneFlowConfig,
        shape: CardShape,
        theme: &ColorPalette,
        floating: bool,
    ) -> Self {
        let style = config.resolved_interface_style();
        let glass = config.glass_panes_enabled();
        let shape = if style == InterfaceStyle::Classic && glass && !floating {
            match shape {
                CardShape::Squircle(_) => CardShape::Squircle(px(0.)),
                CardShape::Morph { radii, comfort } => {
                    let card_radius = crate::app::constants::PANE_RADIUS * comfort;
                    CardShape::Morph {
                        radii: radii.map(|radius| (*radius - card_radius).max(px(0.))),
                        comfort,
                    }
                }
                CardShape::Flush(_) => shape,
            }
        } else {
            shape
        };
        Self {
            style,
            glass,
            shape,
            light: theme.appearance == PaletteAppearance::Light,
            floating,
        }
    }

    pub(super) fn shape_scope<T>(self, paint: impl FnOnce() -> T) -> T {
        interface_style::scoped(
            if self.glass_edge().is_some() {
                Shape::Capsule
            } else {
                Shape::from(self.style)
            },
            paint,
        )
    }

    fn glass_edge(self) -> Option<(Corners<Pixels>, f32)> {
        if !self.glass || self.floating {
            return None;
        }
        match self.shape {
            CardShape::Squircle(radius) => Some((Corners::all(radius), 1.)),
            CardShape::Morph { radii, comfort } => Some((radii, comfort)),
            CardShape::Flush(_) => None,
        }
    }

    pub(crate) fn background(self, color: Hsla, border: Hsla) -> AnyElement {
        if let Some((radii, _)) = self.glass_edge() {
            return gpui::div()
                .absolute()
                .inset_0()
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .rounded_br(radii.bottom_right)
                .rounded_bl(radii.bottom_left)
                .bg(color)
                .into_any_element();
        }
        self.shape_scope(|| self.shape.background(color, Some(border)))
    }

    pub(crate) fn glow(self, attention: bool) -> Option<AnyElement> {
        let (radii, strength) = self.glass_edge()?;
        if self.light || attention {
            return None;
        }
        Some(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    paint_glow(bounds, radii, strength, Shape::Capsule, window);
                },
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    pub(crate) fn border(self, background: Hsla, color: Hsla, attention: bool) -> AnyElement {
        if let Some((radii, strength)) = self.glass_edge()
            && !attention
        {
            return canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    paint_rim(bounds, radii, strength, self.light, Shape::Capsule, window);
                },
            )
            .absolute()
            .inset_0()
            .into_any_element();
        }
        self.shape_scope(|| self.shape.border(background, color, attention))
    }

    pub(super) fn has_glass_rim(self) -> bool {
        self.glass_edge().is_some()
    }
}

pub(crate) fn glass_card_edge(radius: Pixels, appearance: PaletteAppearance) -> AnyElement {
    glass_edge(radius, appearance, Shape::Capsule)
}

pub(crate) fn glass_squircle_edge(radius: Pixels, appearance: PaletteAppearance) -> AnyElement {
    glass_edge(radius, appearance, Shape::Rounded)
}

fn glass_edge(radius: Pixels, appearance: PaletteAppearance, shape: Shape) -> AnyElement {
    let radii = Corners::all(radius);
    let light = appearance == PaletteAppearance::Light;
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            if !light {
                paint_glow(bounds, radii, 1., shape, window);
            }
            paint_rim(bounds, radii, 1., light, shape, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn edge_band(
    bounds: Bounds<Pixels>,
    from: Pixels,
    to: Pixels,
    bottom: bool,
) -> ContentMask<Pixels> {
    let y = if bottom {
        bounds.bottom() - to
    } else {
        bounds.top() + from
    };
    ContentMask {
        bounds: Bounds::new(point(bounds.left(), y), size(bounds.size.width, to - from)),
    }
}

fn paint_glow(
    bounds: Bounds<Pixels>,
    radii: Corners<Pixels>,
    strength: f32,
    shape: Shape,
    window: &mut Window,
) {
    let height = bounds.size.height.as_f32();
    if height <= 0. {
        return;
    }
    let short_side = bounds.size.width.min(bounds.size.height);
    let radii = radii.map(|radius| (*radius).min(short_side / 2.));
    let depth = (height / 2.).min(DARK_GLOW_FALLOFF[DARK_GLOW_FALLOFF.len() - 1].0);
    for (bottom, gain) in [(false, 0.09), (true, 0.12)] {
        for stops in DARK_GLOW_FALLOFF.windows(2) {
            let [(from, start), (to, end)] = [stops[0], stops[1]];
            let clipped_to = to.min(depth);
            if from >= clipped_to {
                break;
            }
            let tint = |amount: f32| {
                let alpha = (amount * gain * 10_000.).round() / 10_000.;
                white().opacity(alpha * strength)
            };
            let stop = |offset: f32| (offset / height * 100_000.).round() / 100_000.;
            let wash = linear_gradient(
                if bottom { 0. } else { 180. },
                linear_color_stop(tint(start), stop(from)),
                linear_color_stop(tint(end), stop(to)),
            );
            window.with_content_mask(
                Some(edge_band(bounds, px(from), px(clipped_to), bottom)),
                |window| {
                    if shape == Shape::Rounded {
                        crate::ui_primitives::squircle::paint_continuous_fill(
                            bounds, radii, wash, window,
                        );
                    } else {
                        window.paint_quad(fill(bounds, wash).corner_radii(radii));
                    }
                },
            );
        }
    }
}

fn paint_rim(
    bounds: Bounds<Pixels>,
    radii: Corners<Pixels>,
    strength: f32,
    light: bool,
    shape: Shape,
    window: &mut Window,
) {
    let short_side = bounds.size.width.min(bounds.size.height);
    if short_side <= px(0.) {
        return;
    }
    let radii = radii.map(|radius| (*radius).min(short_side / 2.));
    let (outline_width, outline_alpha) = if light {
        (px(0.5), 0.12)
    } else {
        (EDGE_WIDTH, 0.4)
    };
    interface_style::scoped(shape, || {
        if let Some(path) = squircle_corners_stroke_path(
            bounds.inset(-outline_width),
            radii.map(|radius| *radius + outline_width),
            outline_width,
        ) {
            window.paint_path(path, black().opacity(outline_alpha * strength));
        }
        if !light && let Some(path) = squircle_corners_stroke_path(bounds, radii, EDGE_WIDTH) {
            window.paint_path(path, white().opacity(0.04 * strength));
        }
    });

    let (top, bottom) = if light { (0.45, 0.45) } else { (0.10, 0.14) };
    for (is_bottom, alpha) in [(true, bottom), (false, top)] {
        if shape == Shape::Rounded {
            if let Some(path) = interface_style::with_rounded_shape(|| {
                squircle_corners_stroke_path(bounds, radii, EDGE_WIDTH)
            }) {
                window.with_content_mask(
                    Some(edge_band(
                        bounds,
                        px(0.),
                        bounds.size.height / 2.,
                        is_bottom,
                    )),
                    |window| {
                        window.paint_path(path, white().opacity(alpha * strength));
                    },
                );
            }
        } else if let Some(path) = inset_rim_path(bounds, radii, is_bottom) {
            window.paint_path(path, white().opacity(alpha * strength));
        }
    }
}

fn inset_rim_path(bounds: Bounds<Pixels>, radii: Corners<Pixels>, bottom: bool) -> Option<Path> {
    let (left_radius, right_radius) = if bottom {
        (radii.bottom_left, radii.bottom_right)
    } else {
        (radii.top_left, radii.top_right)
    };
    let left = bounds.left();
    let right = bounds.right();
    let depth = EDGE_WIDTH.min(bounds.size.height / 2.);
    let at = |x, distance| {
        point(
            x,
            if bottom {
                bounds.bottom() - distance
            } else {
                bounds.top() + distance
            },
        )
    };
    let arc = |path: &mut PathBuilder, radius, sweep, to| {
        if radius == px(0.) {
            path.line_to(to);
        } else {
            path.arc_to(point(radius, radius), px(0.), false, sweep, to);
        }
    };
    let mut path = PathBuilder::fill();
    path.move_to(at(left, left_radius));
    arc(
        &mut path,
        left_radius,
        !bottom,
        at(left + left_radius, px(0.)),
    );
    path.line_to(at(right - right_radius, px(0.)));
    arc(&mut path, right_radius, !bottom, at(right, right_radius));
    path.line_to(at(right, right_radius + depth));
    arc(
        &mut path,
        right_radius,
        bottom,
        at(right - right_radius, depth),
    );
    path.line_to(at(left + left_radius, depth));
    arc(
        &mut path,
        left_radius,
        bottom,
        at(left, left_radius + depth),
    );
    path.close();
    path.build().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, ParentElement, Render, TestAppContext, div};

    struct PaneCard(PaneAppearance, Hsla);

    impl Render for PaneCard {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let appearance = self.0;
            let background = self.1;
            let border = pane_edge_color(&crate::theme::active_palette());

            div()
                .relative()
                .size_full()
                .child(appearance.background(background, border))
                .children(appearance.glow(false))
                .child(appearance.border(background, border, false))
        }
    }

    #[gpui::test]
    fn glass_pane_background_and_glow_follow_the_interface_style(cx: &mut TestAppContext) {
        let theme = crate::theme::default_dark();
        let card = |style| {
            let config = paneflow_config::schema::PaneFlowConfig {
                interface_style: Some(style),
                glass_panes: Some(true),
                ..Default::default()
            };
            PaneAppearance::new(
                &config,
                crate::layout::CardFrame::Card.into(),
                &theme,
                false,
            )
        };
        let fill = theme.background;
        let (pane, cx) = cx.add_window_view(|_, _| PaneCard(card(InterfaceStyle::Rounded), fill));
        cx.simulate_resize(size(px(400.), px(200.)));
        for (style, radius) in [
            (InterfaceStyle::Rounded, crate::app::constants::PANE_RADIUS),
            (InterfaceStyle::Classic, px(0.)),
        ] {
            pane.update(cx, |pane, _| pane.0 = card(style));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                let quads = window.painted_quads();
                let glow = linear_gradient(
                    180.,
                    linear_color_stop(white().opacity(0.045), 0.),
                    linear_color_stop(white().opacity(0.0279), 0.01),
                );
                for background in [fill.into(), glow] {
                    let layer = quads
                        .iter()
                        .find(|q| {
                            q.background == background
                                && q.content_mask.bounds.contains(&q.bounds.origin)
                        })
                        .unwrap();
                    assert_eq!(
                        layer.corner_radii,
                        Corners::all(radius.scale(window.scale_factor())),
                        "{style:?}"
                    );
                }
            });
        }
    }

    #[gpui::test]
    fn only_a_dark_glass_card_paints_the_directional_inner_glow(cx: &mut TestAppContext) {
        let (pane, cx) = cx.add_window_view(|_, _| {
            PaneCard(
                PaneAppearance {
                    style: InterfaceStyle::Classic,
                    glass: false,
                    shape: CardShape::Squircle(crate::app::constants::PANE_RADIUS),
                    light: false,
                    floating: false,
                },
                black(),
            )
        });

        for (style, glass, light, floating, expect_glow) in [
            (InterfaceStyle::Classic, false, false, false, false),
            (InterfaceStyle::Classic, true, false, false, true),
            (InterfaceStyle::Rounded, true, false, false, true),
            (InterfaceStyle::Classic, true, true, false, false),
            (InterfaceStyle::Classic, true, false, true, false),
        ] {
            pane.update(cx, |pane, _| {
                pane.0 = PaneAppearance {
                    style,
                    glass,
                    light,
                    floating,
                    ..pane.0
                };
            });
            let expected = linear_gradient(
                180.,
                linear_color_stop(white().opacity(0.045), 0.),
                linear_color_stop(white().opacity(0.0279), 0.01),
            );
            cx.simulate_resize(size(px(400.), px(200.)));
            let quads = cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                window.painted_quads()
            });
            assert_eq!(
                quads.iter().any(|quad| quad.background == expected),
                expect_glow
            );
        }
    }
    #[gpui::test]
    fn a_light_glass_rim_does_not_use_pixel_snapped_border_quads(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| {
            PaneCard(
                PaneAppearance {
                    style: InterfaceStyle::Classic,
                    glass: true,
                    shape: CardShape::Squircle(crate::app::constants::PANE_RADIUS),
                    light: true,
                    floating: false,
                },
                white(),
            )
        });

        cx.simulate_resize(size(px(400.), px(200.)));
        let quads = cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            window.painted_quads()
        });
        assert!(!quads.iter().any(|quad| {
            quad.border_color == white().opacity(0.45) || quad.border_color == black().opacity(0.12)
        }));
    }

    #[gpui::test]
    fn glass_edges_preserve_the_background_alpha_in_the_rendered_pane(cx: &mut TestAppContext) {
        use crate::window_chrome::veil::{Backdrop, BlurSupport};
        use paneflow_config::schema::BackgroundStyle;

        let (pane, cx) = cx.add_window_view(|_, _| {
            PaneCard(
                PaneAppearance {
                    style: InterfaceStyle::Classic,
                    glass: true,
                    shape: CardShape::Squircle(crate::app::constants::PANE_RADIUS),
                    light: false,
                    floating: false,
                },
                black(),
            )
        });

        let theme = crate::theme::default_dark();
        for (style, expected) in [
            (BackgroundStyle::Themed, theme.background.alpha(1.)),
            (BackgroundStyle::Blended, black().opacity(0.35)),
        ] {
            pane.update(cx, |pane, _| {
                pane.1 = super::super::pane_card_background(
                    &theme,
                    Backdrop::new(style, true, BlurSupport::Full),
                    true,
                );
            });
            let quads = cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                window.painted_quads()
            });
            assert!(
                quads
                    .iter()
                    .any(|quad| quad.background == gpui::Background::from(expected))
            );
        }
    }
}
