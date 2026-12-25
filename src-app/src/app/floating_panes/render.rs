use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, CursorStyle, DispatchPhase, Div, Edges,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, SharedString, Size, StatefulInteractiveElement, Styled, Window, canvas,
    div, point, prelude::FluentBuilder, px, relative, svg,
};
use paneflow_layout::LayerId;

use super::drag::{Grip, resize_cursor};
use super::geometry::{CAPSULE_HEIGHT, CORNER_GRIP, EDGE_GRIP, frame_of, taskbar_slots};
use super::motion::SeenWindow;
use super::{FloatingWindows, UNMEASURED, measured};
use crate::PaneFlowApp;
use crate::app::constants::PANE_RADIUS;
use crate::app::pane_rearrange::lerp_bounds;
use crate::layout::{PaneDensity, SplitPreview};
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::ui_primitives::AccessibleControlExt;
use crate::workspace::{FloatingLayer, Tab};

const WINDOW_SHADOW_OFFSET: f32 = 4.;
const WINDOW_SHADOW_BLUR: f32 = 16.;
const WINDOW_SHADOW_ALPHA: f32 = 0.35;
const CAPSULE_PADDING: f32 = 10.;
const CAPSULE_SPACING: f32 = 8.;
const CAPSULE_ICON: f32 = 16.;
const CAPSULE_ICON_BOX: f32 = 20.;
const CAPSULE_TITLE: f32 = 10.;
const CAPSULE_CLOSE: f32 = 24.;
const CAPSULE_CLOSE_GLYPH: f32 = 10.;
const BADGE_TEXT: f32 = 8.5;
const BADGE_PADDING: f32 = 5.;
const BADGE_RADIUS: f32 = 8.;
const BADGE_FILL_ALPHA: f32 = 0.12;

fn shadow(offset: f32, blur: f32, alpha: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui::black().opacity(alpha),
        offset: point(px(0.), px(offset)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn placed_within(frame: Bounds<Pixels>, content: Size<Pixels>) -> Div {
    div()
        .absolute()
        .left(relative(frame.origin.x / content.width))
        .top(relative(frame.origin.y / content.height))
        .w(relative(frame.size.width / content.width))
        .h(relative(frame.size.height / content.height))
}

fn grips() -> Vec<(Edges<bool>, Div)> {
    let edge = px(EDGE_GRIP);
    let corner = px(CORNER_GRIP);
    let strip = || div().absolute();
    let mut grips = vec![
        (
            Edges {
                left: true,
                ..Edges::default()
            },
            strip().left_0().top(corner).bottom(corner).w(edge),
        ),
        (
            Edges {
                right: true,
                ..Edges::default()
            },
            strip().right_0().top(corner).bottom(corner).w(edge),
        ),
        (
            Edges {
                top: true,
                ..Edges::default()
            },
            strip().top_0().left(corner).right(corner).h(edge),
        ),
        (
            Edges {
                bottom: true,
                ..Edges::default()
            },
            strip().bottom_0().left(corner).right(corner).h(edge),
        ),
    ];
    for left in [true, false] {
        for top in [true, false] {
            let edges = Edges {
                top,
                right: !left,
                bottom: !top,
                left,
            };
            for (width, height) in [(corner, edge), (edge, corner)] {
                let strip = strip().w(width).h(height);
                let strip = if left {
                    strip.left_0()
                } else {
                    strip.right_0()
                };
                grips.push((edges, if top { strip.top_0() } else { strip.bottom_0() }));
            }
        }
    }
    grips
}

fn clear_window_controls(
    layer: &FloatingLayer,
    frame: Bounds<Pixels>,
    content_width: Pixels,
    zoomed: bool,
    cx: &mut App,
) {
    let band = crate::window_chrome::title_band::active();
    let everywhere = Edges::all(true);
    layer.tree.leaf_edges(everywhere, &mut |pane, edges| {
        let slot = band.and_then(|band| {
            if zoomed {
                Some(band.header_slot(everywhere))
            } else {
                band.floating_header_slot(frame, content_width, edges)
            }
        });
        pane.update(cx, |pane, cx| pane.set_floating_header_slot(slot, cx));
    });
}

fn window_panes(layer: &FloatingLayer) -> Vec<gpui::Entity<PaneGroup>> {
    layer.tree.collect_leaves()
}

fn window_title(layer: &FloatingLayer, cx: &App) -> String {
    layer
        .tree
        .first_leaf()
        .map(|pane| pane.read(cx).window_title(cx))
        .unwrap_or_default()
}

fn window_icon(layer: &FloatingLayer, cx: &App) -> AnyElement {
    let ui = crate::theme::active_palette();
    let first = layer.tree.first_leaf();
    let surface = first.as_ref().map(|pane| pane.read(cx).surface());
    let agent = match surface {
        Some(PaneSurface::Terminal(terminal)) => terminal.read(cx).terminal.detected_agent,
        _ => None,
    };
    match agent {
        Some(agent) => {
            crate::pane_group::agent_round_icon(agent, px(CAPSULE_ICON), ui.background.l > 0.5)
        }
        None => svg()
            .size(px(CAPSULE_ICON))
            .flex_none()
            .path(surface.map_or("icons/terminal.svg", PaneSurface::kind_icon))
            .text_color(ui.text_muted_color)
            .into_any_element(),
    }
}

impl PaneFlowApp {
    pub(crate) fn render_floating_windows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut floating = std::mem::take(&mut self.floating_windows);
        let drawn = self
            .shown_tab()
            .map(|tab| self.draw_floating_windows(tab, &mut floating, window, cx))
            .unwrap_or_default();
        self.floating_windows = floating;
        drawn
    }

    fn draw_floating_windows(
        &self,
        tab: &Tab,
        floating: &mut FloatingWindows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let now = Instant::now();
        let reduce_motion = crate::ui_primitives::reduce_motion();
        let grid = measured(self.pane_grid_bounds.get());
        let content = grid.map_or(UNMEASURED, |grid| grid.size);
        floating.held.retain(|held| {
            tab.floating
                .iter()
                .any(|layer| layer.id == held.window && !held.confirmed(layer.bounds, now))
        });
        if floating
            .drag
            .as_ref()
            .is_some_and(|drag| !tab.visible_layers().any(|layer| layer.id == drag.window))
        {
            floating.drag = None;
        }
        let zoomed = tab
            .floating_zoomed
            .as_ref()
            .and_then(|pane| tab.layer_of(pane))
            .map(|layer| layer.id);
        let seen = tab
            .floating
            .iter()
            .map(|layer| SeenWindow {
                id: layer.id,
                frame: frame_of(floating.place_of(layer), content),
                minimized: layer.minimized,
            })
            .collect();
        floating
            .motion
            .advance(tab.id, seen, zoomed, now, reduce_motion);
        if floating.motion.animating() || !floating.held.is_empty() {
            window.request_animation_frame();
        }
        if tab.floating.is_empty() {
            return Vec::new();
        }

        let mut drawn = Vec::new();
        let mut on_top = None;
        let zoom = floating.motion.zoom_value(now, reduce_motion);
        for layer in tab.visible_layers() {
            let rest = frame_of(floating.place_of(layer), content);
            let (mut frame, opacity) = floating.motion.shown(layer.id, rest, now, reduce_motion);
            let covering = zoom
                .filter(|(id, _)| *id == layer.id)
                .map(|(_, value)| value);
            if let Some(value) = covering {
                let whole = Bounds {
                    origin: gpui::Point::default(),
                    size: content,
                };
                frame = lerp_bounds(frame, whole, value);
            }
            clear_window_controls(layer, frame, content.width, covering.is_some(), cx);
            let element = self
                .floating_window(tab, layer, placed_within(frame, content), window, cx)
                .opacity(opacity)
                .into_any_element();
            if covering.is_some() {
                on_top = Some(element);
            } else {
                drawn.push(element);
            }
        }
        if let Some(grid) = grid {
            drawn.extend(self.floating_taskbar(
                tab,
                floating,
                grid,
                now,
                reduce_motion,
                window,
                cx,
            ));
        }
        drawn.extend(on_top);
        drawn.push(self.floating_pointer_listener(tab, floating, cx));
        drawn
    }

    fn floating_window(
        &self,
        tab: &Tab,
        layer: &FloatingLayer,
        frame: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = layer.id;
        let density = PaneDensity::COMFORTABLE;
        let split = self
            .pending_split_palette()
            .filter(|(target, _)| layer.tree.contains_leaf(target));
        let card = layer.tree.sync_card_frames(
            density,
            Edges::default(),
            split
                .as_ref()
                .map(|(target, direction)| (target, *direction)),
            cx,
        );
        let zoomed = tab
            .floating_zoomed
            .as_ref()
            .filter(|pane| layer.tree.contains_leaf(pane));
        let panes = match zoomed {
            Some(pane) => div().size_full().child(pane.clone()).into_any_element(),
            None => {
                let preview = split.map(|(target, direction)| SplitPreview {
                    target,
                    direction,
                    element: std::cell::RefCell::new(Some(self.render_pane_palette(card, cx))),
                });
                let app = cx.weak_entity();
                let on_resize_end = std::rc::Rc::new(move |split: usize, cx: &mut App| {
                    let _ = app.update(cx, |app, cx| app.divider_drag_ended(split, cx));
                });
                layer.tree.render_with_preview(
                    window,
                    cx,
                    Some(on_resize_end),
                    preview.as_ref(),
                    density,
                )
            }
        };
        let background = crate::theme::active_palette().background.alpha(1.);
        frame
            .id(("floating-window", id.0))
            .debug_selector(move || format!("floating-window-{}", id.0))
            .role(gpui::accesskit::Role::Group)
            .aria_label(format!("Floating window: {}", window_title(layer, cx)))
            .occlude()
            .rounded(PANE_RADIUS)
            .bg(background)
            .shadow(shadow(
                WINDOW_SHADOW_OFFSET,
                WINDOW_SHADOW_BLUR,
                WINDOW_SHADOW_ALPHA,
            ))
            .capture_any_mouse_down(
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.floating_window_pressed(id, event, window, cx);
                }),
            )
            .child(panes)
            .when(zoomed.is_none(), |frame| {
                frame.children(grips().into_iter().map(|(edges, strip)| {
                    strip
                        .cursor(resize_cursor(edges))
                        .block_mouse_except_scroll()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                this.floating_window_pressed(id, event, window, cx);
                                this.grab_floating_window(
                                    id,
                                    Grip::Resize(edges),
                                    event.position,
                                    None,
                                    true,
                                    cx,
                                );
                                cx.stop_propagation();
                            }),
                        )
                }))
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn floating_taskbar(
        &self,
        tab: &Tab,
        floating: &mut FloatingWindows,
        grid: Bounds<Pixels>,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let minimized: Vec<&FloatingLayer> = tab
            .floating
            .iter()
            .filter(|layer| layer.minimized)
            .collect();
        let corner = floating.taskbar.corner(
            self.cached_config
                .floating_taskbar_corner
                .unwrap_or_default(),
        );
        let header = tab
            .root
            .is_some()
            .then(crate::app::constants::pane_header_height);
        let slots: Vec<(LayerId, Bounds<Pixels>)> = minimized
            .iter()
            .map(|layer| layer.id)
            .zip(taskbar_slots(grid.size, minimized.len(), corner, header))
            .collect();
        if floating.taskbar.advance(&slots, grid, now, reduce_motion) {
            window.request_animation_frame();
        }
        if slots.is_empty() {
            return None;
        }
        let ui = crate::theme::active_palette();
        let mut bar = div()
            .id("floating-taskbar")
            .debug_selector(|| "floating-taskbar".into())
            .role(gpui::accesskit::Role::Group)
            .aria_label("Minimized Windows")
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        let mut leader = None;
        for (layer, (id, slot)) in minimized.into_iter().zip(slots) {
            let frame = Bounds {
                origin: floating.taskbar.origin(id).unwrap_or(slot.origin),
                size: slot.size,
            };
            let capsule = self
                .taskbar_capsule(layer, frame, floating, grid, cx)
                .into_any_element();
            if floating.taskbar.leads(id) {
                leader = Some(capsule);
            } else {
                bar = bar.child(capsule);
            }
            if let Some((ghost, progress)) =
                floating.motion.departing(id, frame, now, reduce_motion)
            {
                let radius = PANE_RADIUS + (px(CAPSULE_HEIGHT / 2.) - PANE_RADIUS) * progress;
                bar = bar.child(
                    placed_within(ghost, grid.size)
                        .rounded(radius)
                        .border_1()
                        .border_color(ui.divider_color),
                );
            }
        }
        Some(bar.children(leader).into_any_element())
    }

    fn taskbar_capsule(
        &self,
        layer: &FloatingLayer,
        frame: Bounds<Pixels>,
        floating: &FloatingWindows,
        grid: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = layer.id;
        let ui = crate::theme::active_palette();
        let title = window_title(layer, cx);
        let count: usize = window_panes(layer)
            .iter()
            .map(|pane| pane.read(cx).panes().len())
            .sum();
        let label: SharedString = if count > 1 {
            format!("Show {title} and {} More", count - 1)
        } else {
            format!("Show {title}")
        }
        .into();
        let raised = floating.hovered_capsule == Some(id) || floating.taskbar.leads(id);
        let (offset, blur, alpha) = if raised {
            (5., 12., 0.26)
        } else {
            (2., 6., 0.18)
        };
        let fill = if raised {
            ui.surface_hover_color
        } else {
            ui.surface_color
        };
        placed_within(frame, grid.size)
            .id(("floating-capsule", id.0))
            .debug_selector(move || format!("floating-capsule-{}", id.0))
            .accessible_control(gpui::accesskit::Role::Button, label)
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(CAPSULE_SPACING))
            .px(px(CAPSULE_PADDING))
            .rounded(px(CAPSULE_HEIGHT / 2.))
            .border_1()
            .border_color(ui.divider_color)
            .bg(fill.alpha(1.))
            .shadow(shadow(offset, blur, alpha))
            .cursor(CursorStyle::PointingHand)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let next = hovered.then_some(id);
                let current = this.floating_windows.hovered_capsule;
                if (*hovered && current != next) || (!*hovered && current == Some(id)) {
                    this.floating_windows.hovered_capsule = next;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.floating_windows
                        .taskbar
                        .grab(id, event.position, grid.origin);
                    cx.stop_propagation();
                }),
            )
            .on_activate(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                if !this.floating_windows.capsule_dragged {
                    this.show_floating_window(id, cx);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .size(px(CAPSULE_ICON_BOX))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(window_icon(layer, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(CAPSULE_TITLE))
                    .text_color(ui.text_color)
                    .child(title),
            )
            .when(count > 1, |capsule| {
                capsule.child(
                    div()
                        .flex_none()
                        .px(px(BADGE_PADDING))
                        .rounded(px(BADGE_RADIUS))
                        .bg(ui.text_color.opacity(BADGE_FILL_ALPHA))
                        .text_size(px(BADGE_TEXT))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(ui.text_color)
                        .child(count.to_string()),
                )
            })
            .when(
                floating.hovered_capsule == Some(id) && !floating.taskbar.moving(),
                |capsule| {
                    capsule.child(
                        div()
                            .id(("floating-capsule-close", id.0))
                            .accessible_control(gpui::accesskit::Role::Button, "Close Window")
                            .flex_none()
                            .size(px(CAPSULE_CLOSE))
                            .mr(px(-4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .hover(|style| style.bg(ui.text_color.opacity(BADGE_FILL_ALPHA)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_activate(cx.listener(
                                move |this, _: &gpui::ClickEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.request_close_floating_window(id, window, cx);
                                },
                            ))
                            .child(
                                svg()
                                    .size(px(CAPSULE_CLOSE_GLYPH))
                                    .path("icons/close.svg")
                                    .text_color(ui.text_muted_color),
                            ),
                    )
                },
            )
    }

    fn floating_pointer_listener(
        &self,
        tab: &Tab,
        floating: &FloatingWindows,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = cx.weak_entity();
        let drawn_for = self.pane_grid_bounds.get();
        let follows_the_grid = tab.floating.iter().any(|layer| layer.minimized);
        let cursor = if floating.taskbar.moving() {
            Some(CursorStyle::ClosedHand)
        } else {
            floating
                .drag
                .as_ref()
                .filter(|drag| drag.moving())
                .map(|drag| drag.grip.cursor())
        };
        canvas(
            move |bounds, window, _| {
                if follows_the_grid && drawn_for != Some(bounds) {
                    window.request_animation_frame();
                }
            },
            move |_, _, window, _| {
                if let Some(cursor) = cursor {
                    window.set_window_cursor_style(cursor);
                }
                let moved = app.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && moved
                            .update(cx, |app, cx| app.floating_pointer_moved(event, window, cx))
                            .unwrap_or(false)
                    {
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && app
                            .update(cx, |app, cx| {
                                app.floating_pointer_released(event, window, cx)
                            })
                            .unwrap_or(false)
                    {
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}
