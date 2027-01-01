use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, BoxShadow, Div, Element, ElementId, FontWeight,
    GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, Point, SharedString,
    Stateful, Window, div, prelude::*, px, svg,
};

use crate::agent_launcher::TerminalAgent;
use crate::app::sidebar::relative_luminance;
use crate::theme::{ColorPalette, PaletteAppearance};
use crate::ui_primitives::{
    AnimatedHover, AnimatedHoverExt as _, TooltipDelayExt as _, lerp_color, text_tooltip,
};

pub(super) const ARROW_RIGHT: &str = "icons/palette/arrow-right-02.svg";
pub(super) const ARROW_LEFT: &str = "icons/palette/arrow-left-02.svg";

const DARK_TEXT_ABOVE: f32 = 0.21;
const DOT_TURN: Duration = Duration::from_millis(1200);
const DOT_STAGGER: f32 = 0.2 / 1.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Anchor {
    Hero,
    Title,
    Subtitle,
    Previous,
    Continue,
}

#[derive(Default)]
pub(super) struct Centers {
    leaving: RefCell<HashMap<Anchor, Point<Pixels>>>,
    arriving: RefCell<HashMap<Anchor, Point<Pixels>>>,
}

impl Centers {
    pub(super) fn depart(&self) {
        self.leaving.replace(self.arriving.take());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Arriving,
    Leaving,
}

#[derive(Clone)]
pub(super) struct Track {
    pub(super) centers: Rc<Centers>,
    pub(super) side: Side,
    pub(super) progress: f32,
}

fn travelled(from: Point<Pixels>, to: Point<Pixels>, share: f32) -> Point<Pixels> {
    gpui::point((to.x - from.x) * share, (to.y - from.y) * share)
}

impl Track {
    fn offset(&self, anchor: Anchor, natural: Point<Pixels>) -> Point<Pixels> {
        let (other, share) = match self.side {
            Side::Arriving => {
                self.centers.arriving.borrow_mut().insert(anchor, natural);
                (&self.centers.leaving, 1. - self.progress)
            }
            Side::Leaving => (&self.centers.arriving, self.progress),
        };
        other
            .borrow()
            .get(&anchor)
            .map(|center| travelled(natural, *center, share))
            .unwrap_or_default()
    }

    pub(super) fn slide(&self, anchor: Anchor, child: impl IntoElement) -> Slide {
        Slide {
            anchor,
            track: self.clone(),
            child: child.into_any_element(),
        }
    }
}

pub(super) struct Slide {
    anchor: Anchor,
    track: Track,
    child: AnyElement,
}

impl Element for Slide {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let offset = self.track.offset(self.anchor, bounds.center());
        window.with_element_offset(offset, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum Kind {
    Primary,
    Secondary,
    Tertiary,
}

pub(super) struct Tones {
    pub(super) rest: Hsla,
    hovered: Hsla,
    pressed: Hsla,
    border: Option<Hsla>,
    pub(super) text: Hsla,
}

impl Kind {
    pub(super) fn tones(self, ui: &ColorPalette) -> Tones {
        let over = |base: Hsla, share: f32| {
            lerp_color(
                base,
                Hsla {
                    a: 1.,
                    ..ui.overlay_tint_color
                },
                share,
            )
        };
        match self {
            Self::Primary => Tones {
                rest: ui.accent_fill_color,
                hovered: over(ui.accent_fill_color, 0.1),
                pressed: over(ui.accent_fill_color, 0.2),
                border: None,
                text: if relative_luminance(ui.accent_fill_color) > DARK_TEXT_ABOVE {
                    gpui::black()
                } else {
                    gpui::white()
                },
            },
            Self::Secondary => Tones {
                rest: over(ui.surface_color, 0.08),
                hovered: over(ui.surface_color, 0.14),
                pressed: over(ui.surface_color, 0.2),
                border: Some(over(ui.surface_color, 0.16)),
                text: ui.text_color,
            },
            Self::Tertiary => Tones {
                rest: ui.overlay_tint_color.alpha(0.06),
                hovered: ui.overlay_tint_color.alpha(0.1),
                pressed: ui.overlay_tint_color.alpha(0.14),
                border: None,
                text: ui.text_muted_color,
            },
        }
    }
}

pub(in crate::app) struct Button {
    id: &'static str,
    label: SharedString,
    kind: Kind,
    large: bool,
    min_width: f32,
    leading: Option<&'static str>,
    trailing: Option<&'static str>,
    icon_only: bool,
    hint: Option<SharedString>,
}

impl Button {
    pub(in crate::app) fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        kind: Kind,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            kind,
            large: false,
            min_width: 0.,
            leading: None,
            trailing: None,
            icon_only: false,
            hint: None,
        }
    }

    pub(super) fn large(mut self) -> Self {
        self.large = true;
        self
    }

    pub(super) fn at_least(mut self, width: f32) -> Self {
        self.min_width = width;
        self
    }

    pub(super) fn leading(mut self, icon: &'static str) -> Self {
        self.leading = Some(icon);
        self
    }

    pub(super) fn trailing(mut self, icon: &'static str) -> Self {
        self.trailing = Some(icon);
        self
    }

    pub(super) fn only_icon(mut self, icon: &'static str) -> Self {
        self.leading = Some(icon);
        self.icon_only = true;
        self
    }

    pub(in crate::app) fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub(in crate::app) fn render(self, ui: &ColorPalette) -> AnimatedHover {
        let tones = self.kind.tones(ui);
        let (height, padding, text, weight, glyph) = if self.large {
            (40., 22., 16., FontWeight::SEMIBOLD, 18.)
        } else {
            (32., 16., 14., FontWeight::MEDIUM, 16.)
        };
        let side = |icon: Option<&'static str>| if icon.is_some() { 12. } else { padding };
        let icon = move |path: &'static str| {
            svg()
                .flex_none()
                .size(px(glyph))
                .path(path)
                .text_color(tones.text)
        };
        let id = self.id;
        let hint = match self.hint {
            Some(hint) if self.icon_only => Some(format!("{} ({hint})", self.label)),
            Some(hint) => Some(hint.to_string()),
            None => self.icon_only.then(|| self.label.to_string()),
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(gpui::Role::Button)
            .aria_label(self.label.clone())
            .flex_none()
            .h(px(height))
            .min_w(px(self.min_width))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(px(height / 2.))
            .map(|button| {
                if self.icon_only {
                    button.w(px(height))
                } else {
                    button
                        .pl(px(side(self.leading)))
                        .pr(px(side(self.trailing)))
                }
            })
            .bg(tones.rest)
            .when_some(tones.border, |button, border| {
                button.border_1().border_color(border)
            })
            .active(move |style| style.bg(tones.pressed))
            .text_size(px(text))
            .font_weight(weight)
            .text_color(tones.text)
            .whitespace_nowrap()
            .children(self.leading.map(icon))
            .when(!self.icon_only, |button| button.child(self.label))
            .children(self.trailing.map(icon))
            .when_some(hint, |button, hint| {
                button.delayed_tooltip(text_tooltip(hint))
            })
            .animated_hover_bg(tones.rest, tones.hovered)
    }
}

pub(super) fn link(id: &'static str, label: &'static str, ui: &ColorPalette) -> Stateful<Div> {
    let hovered = lerp_color(ui.accent_color, ui.text_color, 0.3);
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex_none()
        .h(px(20.))
        .flex()
        .items_center()
        .text_size(px(13.3))
        .text_color(ui.accent_color)
        .hover(move |style| style.text_color(hovered))
        .child(label)
}

pub(in crate::app) fn space(height: f32) -> Div {
    div().flex_none().h(px(height))
}

pub(super) fn group(ui: &ColorPalette) -> Div {
    div()
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .px(px(14.))
        .py(px(8.))
        .gap(px(12.))
        .rounded(px(10.))
        .bg(ui.text_color.alpha(0.025))
}

pub(super) fn group_label(label: impl Into<SharedString>, ui: &ColorPalette) -> Div {
    div()
        .flex_none()
        .text_size(px(12.7))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui.text_muted_color)
        .child(label.into())
}

pub(super) fn divider(ui: &ColorPalette) -> Div {
    div().flex_none().w_full().h(px(1.)).bg(ui.divider_color)
}

const SEGMENT_HEIGHT: f32 = 34.;
const TALL_SEGMENT_HEIGHT: f32 = 38.;
const TRACK_PADDING: f32 = 3.;
const AGENT_MARK: gpui::Size<Pixels> = gpui::Size {
    width: px(24.),
    height: px(19.),
};
const LEADING_EDGE: Duration = Duration::from_millis(260);
const TRAILING_EDGE: Duration = Duration::from_millis(420);

pub(super) fn settle(share: f32) -> f32 {
    let curve = |near: f32, far: f32, t: f32| {
        let rest = 1. - t;
        3. * rest * rest * t * near + 3. * rest * t * t * far + t * t * t
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..16 {
        let middle = (low + high) / 2.;
        if curve(0.2, 0., middle) < share {
            low = middle;
        } else {
            high = middle;
        }
    }
    curve(0., 1., (low + high) / 2.)
}

#[derive(Clone, Copy)]
struct Edge {
    from: f32,
    to: f32,
    span: Duration,
}

impl Edge {
    fn at(self, elapsed: Duration) -> f32 {
        if elapsed >= self.span {
            return self.to;
        }
        let share = elapsed.as_secs_f32() / self.span.as_secs_f32();
        self.from + (self.to - self.from) * settle(share)
    }
}

struct Knob {
    chosen: usize,
    started: Instant,
    left: Edge,
    right: Edge,
}

impl Knob {
    fn resting_on(chosen: usize, count: usize, now: Instant) -> Self {
        let still = |to: f32| Edge {
            from: to,
            to,
            span: Duration::ZERO,
        };
        Self {
            chosen,
            started: now,
            left: still(chosen as f32 / count as f32),
            right: still((chosen + 1) as f32 / count as f32),
        }
    }

    fn at(&self, now: Instant) -> (f32, f32) {
        let elapsed = now.duration_since(self.started);
        (self.left.at(elapsed), self.right.at(elapsed))
    }

    fn moves(&self, now: Instant) -> bool {
        now.duration_since(self.started) < self.left.span.max(self.right.span)
    }

    fn choose(&mut self, chosen: usize, count: usize, now: Instant) {
        if chosen == self.chosen {
            return;
        }
        let (left, right) = self.at(now);
        let (left_span, right_span) = if chosen > self.chosen {
            (TRAILING_EDGE, LEADING_EDGE)
        } else {
            (LEADING_EDGE, TRAILING_EDGE)
        };
        let rest = Self::resting_on(chosen, count, now);
        *self = Self {
            left: Edge {
                from: left,
                span: left_span,
                ..rest.left
            },
            right: Edge {
                from: right,
                span: right_span,
                ..rest.right
            },
            ..rest
        };
    }
}

#[derive(Clone, Copy)]
enum Mark {
    Glyph(&'static str),
    Agent { agent: TerminalAgent, light: bool },
}

#[derive(Clone, Copy)]
pub(super) struct Face {
    label: &'static str,
    mark: Mark,
    is_named: bool,
}

impl Face {
    pub(super) fn glyph(label: &'static str, icon: &'static str) -> Self {
        Self {
            label,
            mark: Mark::Glyph(icon),
            is_named: true,
        }
    }

    pub(super) fn agent(agent: TerminalAgent, light: bool, is_named: bool) -> Self {
        Self {
            label: agent.display_name(),
            mark: Mark::Agent { agent, light },
            is_named,
        }
    }

    fn render(self, ink: Hsla, hover: Option<(SharedString, Hsla)>) -> Div {
        let color = hover.clone();
        let mark = match self.mark {
            Mark::Glyph(path) => svg()
                .flex_none()
                .size(px(16.))
                .path(path)
                .text_color(ink)
                .when_some(color, |icon, (group, color)| {
                    icon.group_hover(group, move |style| style.text_color(color))
                })
                .into_any_element(),
            Mark::Agent { agent, light } => {
                crate::pane_group::sized_badge(Some(agent), light, AGENT_MARK)
            }
        };
        let label = div()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .text_color(ink)
            .when_some(hover, |label, (group, color)| {
                label.group_hover(group, move |style| style.text_color(color))
            })
            .child(self.label);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(mark)
            .when(self.is_named, |face| face.child(label))
    }
}

#[derive(IntoElement)]
pub(super) struct Segments {
    id: &'static str,
    ui: ColorPalette,
    faces: Vec<Face>,
    chosen: usize,
    buttons: Vec<AnyElement>,
    height: f32,
}

impl Segments {
    pub(super) fn tall(mut self) -> Self {
        self.height = TALL_SEGMENT_HEIGHT;
        self
    }
}

pub(super) fn segments(
    id: &'static str,
    ui: &ColorPalette,
    options: impl IntoIterator<Item = (Face, bool, AnyElement)>,
) -> Segments {
    let mut segments = Segments {
        id,
        ui: *ui,
        faces: Vec::new(),
        chosen: 0,
        buttons: Vec::new(),
        height: SEGMENT_HEIGHT,
    };
    for (index, (face, chosen, button)) in options.into_iter().enumerate() {
        if chosen {
            segments.chosen = index;
        }
        segments.faces.push(face);
        segments.buttons.push(button);
    }
    segments
}

impl RenderOnce for Segments {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            ui,
            faces,
            chosen,
            buttons,
            height,
        } = self;
        let count = faces.len();
        let now = Instant::now();
        let knob = window.use_keyed_state(id, cx, |_, _| Knob::resting_on(chosen, count, now));
        let (left, right, moves) = knob.update(cx, |knob, _| {
            if crate::ui_primitives::reduce_motion() {
                *knob = Knob::resting_on(chosen, count, now);
            } else {
                knob.choose(chosen, count, now);
            }
            let (left, right) = knob.at(now);
            (left, right, knob.moves(now))
        });
        if moves {
            window.request_animation_frame();
        }
        let light = ui.appearance == PaletteAppearance::Light;
        let width = right - left;
        let lit = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(gpui::relative(-left / width))
            .w(gpui::relative(1. / width))
            .flex()
            .children(faces.into_iter().map(|face| {
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(face.render(ui.text_color, None))
            }));
        let knob = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(gpui::relative(left))
            .w(gpui::relative(width))
            .rounded_full()
            .overflow_hidden()
            .bg(if light {
                gpui::white()
            } else {
                lerp_color(ui.surface_color, ui.text_color, 0.18)
            })
            .shadow(vec![
                BoxShadow::new(
                    px(0.),
                    px(0.),
                    if light {
                        gpui::black().opacity(0.1)
                    } else {
                        gpui::white().opacity(0.1)
                    },
                )
                .spread_radius(px(1.)),
                BoxShadow::new(px(0.), px(1.), gpui::black().opacity(0.18)).blur_radius(px(2.)),
            ])
            .child(lit);
        div()
            .w_full()
            .p(px(TRACK_PADDING))
            .rounded_full()
            .bg(ui.text_color.alpha(0.07))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(height))
                    .flex()
                    .children(buttons)
                    .child(knob),
            )
    }
}

pub(super) fn segment(
    id: impl Into<SharedString>,
    face: Face,
    selected: bool,
    ui: &ColorPalette,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.clone();
    div()
        .id(id.clone())
        .debug_selector(move || selector.to_string())
        .group(id.clone())
        .role(gpui::Role::RadioButton)
        .aria_label(face.label)
        .aria_toggled(if selected {
            gpui::accesskit::Toggled::True
        } else {
            gpui::accesskit::Toggled::False
        })
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded_full()
        .child(face.render(ui.text_muted_color, Some((id, ui.text_color))))
}

pub(super) fn keycap(label: String, ui: &ColorPalette) -> Div {
    let (fill, edge) = if ui.is_light() {
        (ui.background, gpui::black().opacity(0.1))
    } else {
        (
            lerp_color(ui.background, ui.foreground, 0.1),
            gpui::white().opacity(0.1),
        )
    };
    div()
        .flex_none()
        .min_w(px(24.))
        .h(px(24.))
        .px(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(fill)
        .shadow(vec![
            BoxShadow::new(px(0.), px(0.), edge).spread_radius(px(1.)),
            BoxShadow::new(px(0.), px(2.), edge),
        ])
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ui.text_color)
        .child(label)
}

pub(super) fn caps_of(shortcut: &str) -> Vec<String> {
    let mut caps = Vec::new();
    for key in shortcut.split_whitespace() {
        let modifiers = key
            .chars()
            .take_while(|symbol| matches!(symbol, '⌘' | '⌃' | '⇧' | '⌥'))
            .count();
        caps.extend(key.chars().take(modifiers).map(String::from));
        let mut rest: String = key.chars().skip(modifiers).collect();
        while let Some(at) = rest.find('+').filter(|at| *at > 0 && at + 1 < rest.len()) {
            caps.push(rest[..at].to_string());
            rest = rest[at + 1..].to_string();
        }
        if !rest.is_empty() {
            caps.push(rest);
        }
    }
    caps
}

fn dot_opacity(turn: f32) -> f32 {
    0.3 + 0.55 * (0.5 - 0.5 * (turn * std::f32::consts::TAU).cos())
}

pub(super) fn dots(color: Hsla) -> AnyElement {
    let row = div()
        .flex_none()
        .h(px(32.))
        .flex()
        .items_center()
        .gap(px(2.));
    let still = crate::ui_primitives::reduce_motion();
    row.children((0..3).map(|index| {
        let dot = div().flex_none().size(px(3.5)).rounded_full().bg(color);
        if still {
            return dot.opacity(0.6).into_any_element();
        }
        dot.with_animation(
            ("onboarding-dot", index as usize),
            gpui::Animation::new(DOT_TURN).repeat(),
            move |dot, turn| {
                dot.opacity(dot_opacity(
                    (turn - DOT_STAGGER * index as f32).rem_euclid(1.),
                ))
            },
        )
        .into_any_element()
    }))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn the_primary_button_is_the_same_blue_with_white_text_in_both_defaults() {
        let dark = Kind::Primary.tones(&crate::theme::default_dark());
        let light = Kind::Primary.tones(&crate::theme::default_light());
        assert_eq!(dark.rest, light.rest);
        assert_eq!(dark.text, gpui::white());
        assert_eq!(light.text, gpui::white());
    }

    #[test]
    fn the_knob_stretches_toward_the_chosen_segment_then_takes_its_size() {
        let start = Instant::now();
        let mut knob = Knob::resting_on(0, 3, start);
        assert!(!knob.moves(start));
        knob.choose(2, 3, start);
        let midway = start + Duration::from_millis(100);
        let (left, right) = knob.at(midway);
        assert!(left > 0. && right < 1. && right - left > 1. / 3.);
        knob.choose(0, 3, midway);
        assert_eq!(knob.at(midway), (left, right));
        let end = midway + TRAILING_EDGE;
        assert_eq!(knob.at(end), (0., 1. / 3.));
        assert!(!knob.moves(end));
    }

    #[test]
    fn a_shortcut_splits_into_one_cap_per_key() {
        assert_eq!(caps_of("Ctrl+Shift+P"), ["Ctrl", "Shift", "P"]);
        assert_eq!(caps_of("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(caps_of("⌘⇧PageUp"), ["⌘", "⇧", "PageUp"]);
        assert_eq!(caps_of("Ctrl+B C"), ["Ctrl", "B", "C"]);
    }

    #[test]
    fn a_shared_part_slides_from_where_it_was_to_where_it_lands() {
        let centers = Rc::new(Centers::default());
        let track = |side, progress| Track {
            centers: centers.clone(),
            side,
            progress,
        };
        let (old, new) = (point(px(100.), px(40.)), point(px(100.), px(90.)));
        track(Side::Arriving, 1.).offset(Anchor::Title, old);
        centers.depart();
        let arriving = |progress| track(Side::Arriving, progress).offset(Anchor::Title, new);
        assert_eq!(arriving(0.), point(px(0.), px(-50.)));
        assert_eq!(arriving(1.), point(px(0.), px(0.)));
        assert_eq!(
            track(Side::Leaving, 1.).offset(Anchor::Title, old),
            point(px(0.), px(50.))
        );
    }
}
