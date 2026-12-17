use crate::ui_primitives::TooltipDelayExt;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, DragMoveEvent, Entity,
    EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, Render, SharedString, Size, StyleRefinement, Styled, Window,
    deferred, div, ease_out_quint, prelude::*, px, rgb, svg,
};

use crate::ui_primitives::action_menu::{ActionMenu, MenuHandlers, MenuItem};
use crate::ui_primitives::squircle::{
    layer_clearance, squircle_band_path, squircle_border, squircle_corners_border,
    squircle_corners_fill, squircle_corners_fill_beneath_border, squircle_fill,
    squircle_fill_beneath_border, squircle_path, squircle_stroke_path,
};
use crate::ui_primitives::{AccessibleControlExt, squircle_skin};

use crate::markdown::MarkdownView;
use crate::pane_drag::{
    DragPreview, DropEdge, PaneDrag, PaneDragCarrier, SPLIT_EDGE_BAND, SessionDrag, SurfaceDrag,
    compute_drop_edge, split_rect,
};
use crate::terminal::{TerminalEvent, TerminalView};

#[derive(Clone)]
pub enum PaneSurface {
    Terminal(Entity<TerminalView>),
    Markdown(Entity<MarkdownView>),
}

impl PaneSurface {
    pub(crate) fn entity_id(&self) -> u64 {
        match self {
            Self::Terminal(view) => view.entity_id().as_u64(),
            Self::Markdown(view) => view.entity_id().as_u64(),
        }
    }
    pub fn as_terminal(&self) -> Option<&Entity<TerminalView>> {
        match self {
            PaneSurface::Terminal(t) => Some(t),
            PaneSurface::Markdown(_) => None,
        }
    }

    pub(crate) fn kind_icon(&self) -> &'static str {
        match self {
            PaneSurface::Terminal(_) => "icons/terminal.svg",
            PaneSurface::Markdown(_) => "icons/file-text.svg",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitFocus {
    Alone,
    Focused,
    Unfocused,
}

impl SplitFocus {
    fn dims(self) -> bool {
        self == Self::Unfocused
    }
}

pub(crate) fn hide_until_hover<E: Styled + InteractiveElement>(
    element: E,
    group: &SharedString,
) -> E {
    element
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
}

fn pane_colors() -> crate::theme::ColorPalette {
    crate::theme::active_palette()
}

pub(crate) fn pane_card_background(
    theme: &crate::theme::ColorPalette,
    backdrop: crate::window_chrome::veil::Backdrop,
    terminal_selected: bool,
) -> Hsla {
    if terminal_selected {
        backdrop.terminal_card(theme.background)
    } else {
        theme.background
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CardShape {
    Squircle(Pixels),
    Flush(gpui::Edges<bool>),
    Morph {
        radii: gpui::Corners<Pixels>,
        comfort: f32,
    },
}

impl From<crate::layout::CardFrame> for CardShape {
    fn from(frame: crate::layout::CardFrame) -> Self {
        match frame {
            crate::layout::CardFrame::Card => Self::Squircle(crate::app::constants::PANE_RADIUS),
            crate::layout::CardFrame::Flush(edges) => Self::Flush(edges),
            crate::layout::CardFrame::Morph { outer, comfort } => Self::Morph {
                radii: crate::layout::morph_corners(outer, comfort),
                comfort,
            },
        }
    }
}

impl CardShape {
    fn overlay(self, color: Hsla) -> AnyElement {
        match self {
            Self::Squircle(radius) => squircle_fill(radius, color),
            Self::Flush(edges) => crate::layout::flush_fill(edges, color).into_any_element(),
            Self::Morph { radii, .. } => squircle_corners_fill(radii, color),
        }
    }

    pub(crate) fn background(self, color: Hsla, border: Option<Hsla>) -> AnyElement {
        let (border_width, border_color) = card_border_edge(border);
        match self {
            Self::Squircle(radius) => pane_card_fill(radius, color, border),
            Self::Flush(edges) => crate::layout::flush_fill(edges, color).into_any_element(),
            Self::Morph { radii, .. } if card_paints_quads(color) => {
                squircle_corners_fill(radii, color)
            }
            Self::Morph { radii, .. } => {
                squircle_corners_fill_beneath_border(radii, color, border_width, border_color)
            }
        }
    }

    pub(crate) fn border(self, background: Hsla, color: Hsla, outline: bool) -> AnyElement {
        match self {
            Self::Squircle(radius) if card_paints_quads(background) => div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .border_1()
                .border_color(color)
                .into_any_element(),
            Self::Squircle(radius) => {
                squircle_border(radius, CARD_BORDER_WIDTH, color).into_any_element()
            }
            Self::Flush(edges) if outline => {
                crate::layout::flush_outline(edges, color).into_any_element()
            }
            Self::Flush(edges) => crate::layout::flush_border(edges, color).into_any_element(),
            Self::Morph { radii, .. } if card_paints_quads(background) => div()
                .absolute()
                .inset_0()
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .rounded_br(radii.bottom_right)
                .rounded_bl(radii.bottom_left)
                .border_1()
                .border_color(color)
                .into_any_element(),
            Self::Morph { radii, .. } => {
                squircle_corners_border(radii, CARD_BORDER_WIDTH, color).into_any_element()
            }
        }
    }

    fn drop_veil_radius(self) -> Pixels {
        match self {
            Self::Squircle(radius) => crate::ui_primitives::interface_style::pick(
                (radius - px(OVERLAY_MARGIN)).max(px(OVERLAY_RADIUS)),
                px(OVERLAY_RADIUS),
            ),
            Self::Flush(_) | Self::Morph { .. } => px(OVERLAY_RADIUS),
        }
    }

    pub(crate) fn tab_chip_radius(self) -> Option<Pixels> {
        if crate::ui_primitives::interface_style::classic() {
            return Some(px(CLASSIC_TAB_RADIUS));
        }
        let compact = crate::app::constants::PANEL_CORNER_RADIUS - px(ROUNDED_TAB_VERTICAL_INSET);
        match self {
            Self::Squircle(_) => None,
            Self::Flush(_) => Some(compact),
            Self::Morph { comfort, .. } => {
                Some(compact + (px(unified_tab_height() / 2.) - compact) * comfort)
            }
        }
    }

    fn drop_veil(self, background: Hsla, fill: Hsla, stroke: Hsla) -> AnyElement {
        let radius = self.drop_veil_radius();
        if !matches!(self, Self::Squircle(_)) || card_paints_quads(background) {
            return div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .bg(fill)
                .border_2()
                .border_color(stroke)
                .into_any_element();
        }
        div()
            .absolute()
            .inset_0()
            .child(squircle_fill_beneath_border(radius, fill, px(2.), stroke))
            .child(squircle_border(radius, px(2.), stroke))
            .into_any_element()
    }
}

fn card_paints_quads(background: Hsla) -> bool {
    cfg!(target_os = "linux")
        && background.a < 1.0
        && !crate::ui_primitives::interface_style::circular()
}

fn card_border_edge(border: Option<Hsla>) -> (Pixels, Hsla) {
    border.map_or((px(0.), gpui::transparent_black()), |color| {
        (CARD_BORDER_WIDTH, color)
    })
}

fn pane_card_fill(radius: Pixels, color: Hsla, border: Option<Hsla>) -> AnyElement {
    if card_paints_quads(color) {
        div()
            .absolute()
            .inset_0()
            .rounded(radius)
            .bg(color)
            .into_any_element()
    } else {
        let (border_width, border_color) = card_border_edge(border);
        squircle_fill_beneath_border(radius, color, border_width, border_color)
    }
}

const CARD_BORDER_WIDTH: Pixels = px(1.);
const HEADER_GAP: f32 = 7.0;
const SECTION_PX: f32 = crate::app::constants::PANE_CONTENT_INSET_X;
const ACTION_BUTTON_WIDTH: f32 = crate::app::constants::HEADER_BUTTON_WIDTH;
const ACTION_BUTTON_HEIGHT: f32 = crate::app::constants::HEADER_BUTTON_HEIGHT;
const ACTION_ICON_SIZE: f32 = crate::app::constants::PANE_ACTION_ICON_SIZE;
const ACTION_GAP: f32 = 0.;

const HEADER_GROUP: &str = "pane-header-group";
const HEADER_HOVER_MS: u64 = 120;
const PANE_DIM_FADE_MS: u64 = 130;
const FOCUSED_PANE_BORDER_ALPHA: f32 = 0.24;
const UNFOCUSED_PANE_TITLE_ALPHA: f32 = 0.65;
const PANE_DIM_EPSILON: f32 = 0.002;
const OVERLAY_MARGIN: f32 = 8.0;
const UNIFIED_TAB_BAR_INSET: f32 = 6.0;
pub(crate) const ROUNDED_TAB_VERTICAL_INSET: f32 = 3.0;

pub(crate) fn unified_tab_bar_inset() -> f32 {
    crate::ui_primitives::interface_style::pick(ROUNDED_TAB_VERTICAL_INSET, UNIFIED_TAB_BAR_INSET)
}

fn unified_tab_height() -> f32 {
    crate::ui_primitives::interface_style::pick(
        crate::app::constants::ROUNDED_PANE_HEADER_HEIGHT - 2. * ROUNDED_TAB_VERTICAL_INSET,
        TAB_BADGE_HEIGHT + 2. * (CLASSIC_TAB_BADGE_INSET + UNIFIED_TAB_BORDER_WIDTH),
    )
}
const CLASSIC_TAB_BADGE_INSET: f32 = 3.0;
const TAB_BADGE_ART_SIDE_SPILL: f32 = 1.0;
const CLASSIC_TAB_BADGE_LEADING_INSET: f32 = CLASSIC_TAB_BADGE_INSET + TAB_BADGE_ART_SIDE_SPILL;
const CLASSIC_TAB_GAP: f32 = 8.0;
const CLASSIC_TAB_CLOSE_RADIUS: f32 = 4.0;
const CLASSIC_TAB_RADIUS: f32 =
    TAB_BADGE_RADIUS + CLASSIC_TAB_BADGE_INSET + UNIFIED_TAB_BORDER_WIDTH;
const CLASSIC_TAB_CLOSE_INSET: f32 =
    CLASSIC_TAB_RADIUS - CLASSIC_TAB_CLOSE_RADIUS - UNIFIED_TAB_BORDER_WIDTH;
const ROUNDED_TAB_EDGE_INSET: f32 = 3.0;
const ROUNDED_TAB_GAP: f32 = 8.0;
pub(crate) const ROUNDED_TAB_BADGE_WIDTH: f32 = 20.0;
pub(crate) const ROUNDED_TAB_BADGE_HEIGHT: f32 = 16.0;
pub(crate) const ROUND_TAB_BADGE_SIZE: f32 = 16.0;
const ROUND_TAB_BADGE_INSET: f32 = 2.0;
const ROUND_BADGES: &[(&str, &str)] = &[
    (
        "icons/tiles/git-changes.svg",
        "icons/tiles/round/git-changes.svg",
    ),
    (
        "icons/tiles/git-changes-dark.svg",
        "icons/tiles/round/git-changes-dark.svg",
    ),
    ("icons/tiles/files.svg", "icons/tiles/round/files.svg"),
    (
        "icons/tiles/files-dark.svg",
        "icons/tiles/round/files-dark.svg",
    ),
    ("icons/tiles/shell.svg", "icons/tiles/round/shell.svg"),
    (
        "icons/tiles/shell-dark.svg",
        "icons/tiles/round/shell-dark.svg",
    ),
    (
        "icons/tiles/claude-code.svg",
        "icons/tiles/round/claude-code.svg",
    ),
    (
        "icons/tiles/claude-code-dark.svg",
        "icons/tiles/round/claude-code-dark.svg",
    ),
    ("icons/tiles/codex.svg", "icons/tiles/round/codex.svg"),
    (
        "icons/tiles/codex-dark.svg",
        "icons/tiles/round/codex-dark.svg",
    ),
    ("icons/tiles/opencode.svg", "icons/tiles/round/opencode.svg"),
    (
        "icons/tiles/opencode-dark.svg",
        "icons/tiles/round/opencode-dark.svg",
    ),
    ("icons/tiles/amp.svg", "icons/tiles/round/amp.svg"),
    ("icons/tiles/amp-dark.svg", "icons/tiles/round/amp-dark.svg"),
    (
        "icons/tiles/antigravity.svg",
        "icons/tiles/round/antigravity.svg",
    ),
    (
        "icons/tiles/antigravity-dark.svg",
        "icons/tiles/round/antigravity-dark.svg",
    ),
    ("icons/tiles/droid.svg", "icons/tiles/round/droid.svg"),
    (
        "icons/tiles/droid-dark.svg",
        "icons/tiles/round/droid-dark.svg",
    ),
    ("icons/tiles/fx.svg", "icons/tiles/round/fx.svg"),
    ("icons/tiles/fx-dark.svg", "icons/tiles/round/fx-dark.svg"),
    ("icons/tiles/gemini.svg", "icons/tiles/round/gemini.svg"),
    (
        "icons/tiles/gemini-dark.svg",
        "icons/tiles/round/gemini-dark.svg",
    ),
    ("icons/tiles/copilot.svg", "icons/tiles/round/copilot.svg"),
    (
        "icons/tiles/copilot-dark.svg",
        "icons/tiles/round/copilot-dark.svg",
    ),
    ("icons/tiles/grok.svg", "icons/tiles/round/grok.svg"),
    (
        "icons/tiles/grok-dark.svg",
        "icons/tiles/round/grok-dark.svg",
    ),
    ("icons/tiles/hermes.svg", "icons/tiles/round/hermes.svg"),
    (
        "icons/tiles/hermes-dark.svg",
        "icons/tiles/round/hermes-dark.svg",
    ),
    ("icons/tiles/goose.svg", "icons/tiles/round/goose.svg"),
    (
        "icons/tiles/goose-dark.svg",
        "icons/tiles/round/goose-dark.svg",
    ),
    ("icons/tiles/vibe.svg", "icons/tiles/round/vibe.svg"),
    (
        "icons/tiles/vibe-dark.svg",
        "icons/tiles/round/vibe-dark.svg",
    ),
];
const ROUND_DRAWN_BADGES: &[(&str, &str, &str)] = &[
    (
        "com.muse.code",
        "icons/tiles/round/muse-code.svg",
        "icons/tiles/round/muse-code-dark.svg",
    ),
    (
        "ai.openclaw.cli",
        "icons/tiles/round/openclaw.svg",
        "icons/tiles/round/openclaw-dark.svg",
    ),
    (
        "ai.opencode.cli",
        "icons/tiles/round/opencode.svg",
        "icons/tiles/round/opencode-dark.svg",
    ),
    (
        "dev.mariozechner.pi",
        "icons/tiles/round/pi.svg",
        "icons/tiles/round/pi-dark.svg",
    ),
];
const UNIFIED_TAB_WIDTH: f32 = 208.0;
const UNIFIED_TAB_MIN_WIDTH: f32 = 96.0;
const UNIFIED_TAB_ICON_ONLY_INSET: f32 = 10.0;
const UNIFIED_TAB_BORDER_WIDTH: f32 = 1.0;
const UNIFIED_TAB_ICON_ONLY_WIDTH: f32 =
    2. * UNIFIED_TAB_ICON_ONLY_INSET + TAB_BADGE_WIDTH + 2. * UNIFIED_TAB_BORDER_WIDTH;
const _: () = assert!(
    UNIFIED_TAB_ICON_ONLY_WIDTH + UNIFIED_TAB_BAR_INSET + 2. <= crate::layout::MIN_PANE_SIZE
);
const TAB_BAR_DIVIDER_WIDTH: f32 = 1.0;
const TAB_BAR_DIVIDER_MARGIN: f32 = 6.0;
const DETACHED_TAB_BUTTON_SIZE: f32 = 32.0;
const DETACHED_NEW_TAB_MARGIN: f32 = 7.0;
const DETACHED_REATTACH_MARGIN: f32 = 3.0;
pub(crate) const UNIFIED_TAB_CLOSE_GLYPH_SIZE: f32 = 12.0;
const OVERLAY_RADIUS: f32 = 8.0;
const DROP_OVERLAY_BLUE: u32 = 0x007aff;
const DROP_OVERLAY_BACKGROUND_ALPHA: f32 = 0.10;

const SWAP_OVERLAY_FILL_ALPHA: f32 = 0.10;
const SWAP_OVERLAY_BORDER_ALPHA: f32 = 0.22;
const MAX_SURFACE_TITLE_LEN: usize = 24;
pub const MAX_PANE_TABS: usize = 8;
const TAB_BAR_HEIGHT: f32 = 26.0;
const TAB_BAR_GAP: f32 = 3.0;
const TAB_BAR_BOTTOM_INSET: f32 = 6.0;
const TAB_ICON_SIZE: f32 = 13.0;
const NEW_TAB_DIGIT_MNEMONICS: &[char] = &['1', '2', '3', '4', '5', '6', '7', '8', '9'];
const TAB_CLOSE_SIZE: f32 = 16.0;
const TAB_CLOSE_GLYPH_SIZE: f32 = 10.0;
pub(crate) const TAB_FADE_WIDTH: f32 = 28.0;
pub(crate) const TAB_BADGE_WIDTH: f32 = 24.0;
pub(crate) const TAB_BADGE_HEIGHT: f32 = 20.0;
const TAB_BADGE_RADIUS: f32 = 6.0;
const TAB_BADGE_LOGO_SIZE: f32 = 13.0;
const TAB_BADGE_GRAPHITE_TOP: u32 = 0x3a3c3e;
const TAB_BADGE_GRAPHITE_BOTTOM: u32 = 0x1d2021;
const TAB_BADGE_GRAPHITE_BOTTOM_STOP: f32 = 0.6;
const TAB_BADGE_GRAPHITE_RING: u32 = 0x080b0c;
const TAB_BADGE_GRAPHITE_LOGO: u32 = 0xe8eaeb;
const TAB_BADGE_TINT_SHEEN: f32 = 0.1;
const TAB_BADGE_TINT_SHADE: f32 = 0.95;
const TAB_BADGE_RING_SHADE: f32 = 0.2;
const TAB_BADGE_LIGHT_RING_SHADE: f32 = 0.78;
const TAB_BADGE_FRAME_WIDTH: f32 = 1.0;
const TAB_BADGE_LIGHT_FRAME_ALPHA: f32 = 0.14;
const TAB_BADGE_LIGHT_EDGE_ALPHA: f32 = 0.1;
const TAB_BADGE_RIM_ALPHA: f32 = 0.05;
const TAB_BADGE_HIGHLIGHT_ALPHA: f32 = 0.22;
const TAB_BADGE_DARK_GLYPH_LUMA: f32 = 0.6;

fn scale_rgb(color: gpui::Rgba, factor: f32) -> gpui::Rgba {
    gpui::Rgba {
        r: color.r * factor,
        g: color.g * factor,
        b: color.b * factor,
        a: color.a,
    }
}

fn lift_rgb(color: gpui::Rgba, amount: f32) -> gpui::Rgba {
    gpui::Rgba {
        r: color.r + (1. - color.r) * amount,
        g: color.g + (1. - color.g) * amount,
        b: color.b + (1. - color.b) * amount,
        a: color.a,
    }
}

const SHELL_BADGE_LIGHT: &str = "icons/tiles/shell.svg";
const SHELL_BADGE_DARK: &str = "icons/tiles/shell-dark.svg";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadgeArt {
    Tile(&'static str),
    Drawn(crate::agent_launcher::TerminalAgent),
}

fn badge_art(agent: Option<crate::agent_launcher::TerminalAgent>, light: bool) -> BadgeArt {
    match agent {
        None if light => BadgeArt::Tile(SHELL_BADGE_LIGHT),
        None => BadgeArt::Tile(SHELL_BADGE_DARK),
        Some(agent) => agent
            .badge_icon(light)
            .map_or(BadgeArt::Drawn(agent), BadgeArt::Tile),
    }
}

pub(crate) fn tab_badge(agent: Option<crate::agent_launcher::TerminalAgent>) -> AnyElement {
    let light = pane_colors().background.l > 0.5;
    if let Some(path) = round_tab_badge(agent, light) {
        return round_badge(path);
    }
    sized_badge(agent, light, tab_badge_size())
}

pub(crate) fn tile_tab_badge(light_tile: &'static str, dark_tile: &'static str) -> AnyElement {
    let light = pane_colors().background.l > 0.5;
    let tile = if light { light_tile } else { dark_tile };
    let round = (!crate::ui_primitives::interface_style::classic())
        .then(|| {
            ROUND_BADGES
                .iter()
                .find(|(square, _)| *square == tile)
                .map(|(_, round)| *round)
        })
        .flatten();
    match round {
        Some(path) => round_badge(path),
        None => icon_badge(tile, light, tab_badge_size(), gpui::size(1., 1.)),
    }
}

fn round_badge(path: &'static str) -> AnyElement {
    div()
        .flex_none()
        .size(px(ROUND_TAB_BADGE_SIZE))
        .child(crate::device_svg::stretched_device_svg(
            path,
            gpui::size(1., 1.),
        ))
        .into_any_element()
}

pub(crate) fn round_tab_badge(
    agent: Option<crate::agent_launcher::TerminalAgent>,
    light: bool,
) -> Option<&'static str> {
    if crate::ui_primitives::interface_style::classic() {
        return None;
    }
    match badge_art(agent, light) {
        BadgeArt::Tile(tile) => ROUND_BADGES
            .iter()
            .find(|(square, _)| *square == tile)
            .map(|(_, round)| *round),
        BadgeArt::Drawn(agent) => ROUND_DRAWN_BADGES
            .iter()
            .find(|(id, _, _)| *id == agent.runtime().id)
            .map(|(_, light_art, dark_art)| if light { *light_art } else { *dark_art }),
    }
}

pub(crate) fn tab_badge_size() -> gpui::Size<Pixels> {
    crate::ui_primitives::interface_style::pick(
        gpui::size(px(ROUNDED_TAB_BADGE_WIDTH), px(ROUNDED_TAB_BADGE_HEIGHT)),
        gpui::size(px(TAB_BADGE_WIDTH), px(TAB_BADGE_HEIGHT)),
    )
}

pub(crate) fn sized_badge(
    agent: Option<crate::agent_launcher::TerminalAgent>,
    light: bool,
    badge: gpui::Size<Pixels>,
) -> AnyElement {
    stretched_badge(agent, light, badge, gpui::size(1., 1.))
}

pub(crate) fn stretched_badge(
    agent: Option<crate::agent_launcher::TerminalAgent>,
    light: bool,
    badge: gpui::Size<Pixels>,
    stretch: gpui::Size<f32>,
) -> AnyElement {
    match badge_art(agent, light) {
        BadgeArt::Tile(path) => icon_badge(path, light, badge, stretch),
        BadgeArt::Drawn(agent) => drawn_badge(agent, light, badge),
    }
}

fn drawn_badge(
    agent: crate::agent_launcher::TerminalAgent,
    light: bool,
    badge: gpui::Size<Pixels>,
) -> AnyElement {
    let logo_size = px(TAB_BADGE_LOGO_SIZE) * (badge.height / px(TAB_BADGE_HEIGHT));
    let graphite = gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(rgb(TAB_BADGE_GRAPHITE_TOP), 0.),
        gpui::linear_color_stop(
            rgb(TAB_BADGE_GRAPHITE_BOTTOM),
            TAB_BADGE_GRAPHITE_BOTTOM_STOP,
        ),
    );
    let graphite_ring: Hsla = rgb(TAB_BADGE_GRAPHITE_RING).into();
    let (background, ring, glyph) = match agent.badge_tile() {
        Some(tint) if !agent.icon_multicolor() => {
            let tint = rgb(tint);
            let logo_color = agent
                .badge_logo()
                .map(|logo| rgb(logo).into())
                .unwrap_or_else(|| {
                    if is_light_tile(tint) {
                        gpui::black()
                    } else {
                        gpui::white()
                    }
                });
            let (background, ring) = tinted_badge_colors(tint);
            (
                background,
                ring,
                crate::settings::components::render_logo(
                    agent.icon_path(),
                    false,
                    logo_size,
                    logo_color,
                ),
            )
        }
        _ => (
            graphite,
            graphite_ring,
            crate::settings::components::render_logo(
                agent.icon_path(),
                agent.icon_multicolor(),
                logo_size,
                rgb(TAB_BADGE_GRAPHITE_LOGO).into(),
            ),
        ),
    };
    sized_badge_tile(background, ring, glyph, light, badge)
}

pub(crate) fn pane_tab_fills_active() -> bool {
    crate::ui_primitives::interface_style::classic()
}

pub(crate) fn active_pane_tab_text(text_color: Hsla, light: bool) -> Hsla {
    if pane_tab_fills_active() || light {
        text_color
    } else {
        gpui::white()
    }
}

pub(crate) fn pane_tab_reveals_close() -> bool {
    !crate::ui_primitives::interface_style::classic()
}

fn unified_tab_hover_background() -> Hsla {
    let ui = pane_colors();
    if ui.background.l > 0.5 {
        ui.text_color.opacity(0.05)
    } else {
        crate::app::constants::sidebar_tab_hover_background()
    }
}

pub(crate) fn unified_tab_chip(
    id: SharedString,
    group: SharedString,
    active: bool,
    fill_active: bool,
    radius: Option<Pixels>,
) -> gpui::Stateful<gpui::Div> {
    let ui = pane_colors();
    let light = ui.background.l > 0.5;
    let active_border = if light {
        gpui::black().opacity(0.08)
    } else {
        gpui::white().opacity(0.08)
    };
    let active_bg = if light {
        ui.card_color
    } else {
        crate::app::constants::sidebar_tab_active_background()
    };
    let hover_bg = unified_tab_hover_background();
    unified_tab_frame(id, group, radius)
        .when(active && fill_active, |chip| {
            chip.bg(active_bg).border_color(active_border)
        })
        .when(!active, |chip| chip.hover(|style| style.bg(hover_bg)))
}

fn unified_tab_frame(
    id: SharedString,
    group: SharedString,
    radius: Option<Pixels>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .group(group)
        .flex_none()
        .h(px(unified_tab_height()))
        .flex()
        .flex_row()
        .items_center()
        .map(|chip| {
            if crate::ui_primitives::interface_style::classic() {
                chip.gap(px(CLASSIC_TAB_GAP))
                    .pl(px(CLASSIC_TAB_BADGE_LEADING_INSET))
                    .pr(px(CLASSIC_TAB_CLOSE_INSET))
            } else {
                chip.gap(px(ROUNDED_TAB_GAP))
                    .pl(px(ROUND_TAB_BADGE_INSET))
                    .pr(px(ROUNDED_TAB_EDGE_INSET))
            }
        })
        .map(|chip| match radius {
            Some(radius) => chip.rounded(radius),
            None => chip.rounded_full(),
        })
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor(gpui::CursorStyle::Arrow)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

type TabCloseBuilder = Box<dyn FnOnce(f32) -> gpui::Stateful<gpui::Div>>;

fn revealing_pane_tab(
    chip: gpui::Stateful<gpui::Div>,
    close: Option<TabCloseBuilder>,
) -> crate::ui_primitives::AnimatedHover {
    use crate::ui_primitives::AnimatedHoverExt as _;
    chip.gap(px(0.))
        .animated_hover_element(move |chip, progress| {
            if let Some(close) = close {
                chip.extend([revealed_tab_close(close(progress), progress)]);
            }
        })
        .with_motion(CLOSE_REVEAL_MOTION, crate::ui_primitives::ease_out_cubic)
}

fn rounded_tab_hover_fill(
    id: SharedString,
    radius: Option<Pixels>,
) -> crate::ui_primitives::AnimatedHover {
    use crate::ui_primitives::AnimatedHoverExt as _;
    let fill = Hsla {
        a: ROUNDED_TAB_HOVER_FILL_ALPHA,
        ..pane_colors().text_color
    };
    div()
        .id(id)
        .absolute()
        .inset(px(-1.))
        .map(|layer| match radius {
            Some(radius) => layer.rounded(radius),
            None => layer.rounded_full(),
        })
        .animated_hover_bg(fill.opacity(0.), fill)
        .with_motion(
            ROUNDED_TAB_HOVER_FILL_MOTION,
            crate::ui_primitives::ease_out_cubic,
        )
}

fn move_glyph_on_hover(icon: AnyElement, group: &SharedString, color: Hsla) -> AnyElement {
    div()
        .flex_none()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .group_hover(group.clone(), |style| style.opacity(0.))
                .child(icon),
        )
        .child(
            div()
                .debug_selector(|| PANE_TAB_MOVE_GLYPH.into())
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .child(
                    svg()
                        .size(px(MOVE_GLYPH_SIZE))
                        .flex_none()
                        .path(MOVE_GLYPH)
                        .text_color(color),
                ),
        )
        .into_any_element()
}

fn revealed_tab_close(close: gpui::Stateful<gpui::Div>, progress: f32) -> AnyElement {
    div()
        .debug_selector(|| PANE_TAB_CLOSE_SLOT.into())
        .flex_none()
        .flex()
        .items_center()
        .justify_end()
        .overflow_hidden()
        .w(px((ROUNDED_TAB_GAP + TAB_CLOSE_SIZE) * progress))
        .opacity(progress)
        .child(close)
        .into_any_element()
}

pub(crate) fn tab_close_glyph_reveal(progress: f32) -> gpui::Transformation {
    let scale = CLOSE_REVEAL_START_SCALE + (1. - CLOSE_REVEAL_START_SCALE) * progress;
    gpui::Transformation::rotate(gpui::radians(
        -std::f32::consts::FRAC_PI_2 * (1. - progress),
    ))
    .with_scaling(gpui::size(scale, scale))
}

const CLOSE_REVEAL_MOTION: std::time::Duration = std::time::Duration::from_millis(150);

const ROUNDED_TAB_HOVER_FILL_ALPHA: f32 = 0.08;

const ROUNDED_TAB_HOVER_FILL_MOTION: std::time::Duration = std::time::Duration::from_millis(80);

const MOVE_GLYPH: &str = "icons/move.svg";

const MOVE_GLYPH_SIZE: f32 = 13.0;

const PANE_TAB_MOVE_GLYPH: &str = "pane-tab-move-glyph";

const CLOSE_REVEAL_START_SCALE: f32 = 0.5;

pub(crate) const PANE_TAB_CLOSE_SLOT: &str = "pane-tab-close-slot";

const SANDBOXED_TAB_TOOLTIP: &str = "Sandboxed: Paneflow and other panes are out of reach";

const SANDBOX_TAB_MARKER_SIZE: f32 = 12.;

pub(crate) fn sandbox_tab_marker(color: Hsla) -> AnyElement {
    svg()
        .size(px(SANDBOX_TAB_MARKER_SIZE))
        .flex_none()
        .path("icons/shield-sandbox.svg")
        .text_color(color)
        .into_any_element()
}

pub(crate) fn unified_tab_icon(path: &'static str, color: Hsla) -> AnyElement {
    svg()
        .w(px(20.))
        .h(px(17.))
        .flex_none()
        .path(path)
        .text_color(color)
        .into_any_element()
}

pub(crate) fn unified_tab_label(color: Hsla) -> gpui::Div {
    div()
        .flex_initial()
        .min_w_0()
        .text_ellipsis()
        .whitespace_nowrap()
        .text_size(crate::ui_primitives::BODY)
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(color)
}

pub(crate) const PANE_TABS_LABEL: &str = "Pane tabs";

pub(crate) const NEW_PANE_TAB_LABEL: &str = "New tab";

fn expose_new_tab_button(
    button: gpui::Stateful<gpui::Div>,
    menu_open: bool,
) -> gpui::Stateful<gpui::Div> {
    button
        .role(gpui::accesskit::Role::Button)
        .aria_label(NEW_PANE_TAB_LABEL)
        .aria_expanded(menu_open)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TabPlace {
    pub(crate) index: usize,
    pub(crate) count: usize,
    pub(crate) selected: bool,
}

pub(crate) fn tab_list(
    strip: gpui::Stateful<gpui::Div>,
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    strip.role(gpui::accesskit::Role::TabList).aria_label(label)
}

pub(crate) fn expose_tab(
    chip: gpui::Stateful<gpui::Div>,
    title: impl Into<SharedString>,
    place: TabPlace,
) -> gpui::Stateful<gpui::Div> {
    chip.role(gpui::accesskit::Role::Tab)
        .aria_label(title)
        .aria_selected(place.selected)
        .aria_position_in_set(place.index + 1)
        .aria_size_of_set(place.count)
}

pub(crate) fn tab_close_label(title: &str) -> SharedString {
    format!("Close {title}").into()
}

pub(crate) fn tab_close_button(
    id: SharedString,
    pill: bool,
    title: &str,
) -> gpui::Stateful<gpui::Div> {
    let ui = pane_colors();
    div()
        .id(id)
        .role(gpui::accesskit::Role::Button)
        .aria_label(tab_close_label(title))
        .flex_none()
        .size(px(TAB_CLOSE_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .map(|button| {
            if pill {
                button.rounded_full()
            } else {
                button.rounded(px(CLASSIC_TAB_CLOSE_RADIUS))
            }
        })
        .hover(|style| style.bg(ui.overlay_tint_color.opacity(0.12)))
}

pub(crate) fn tab_strip_fades(scroll: gpui::ScrollHandle, fade_color: Hsla) -> AnyElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if fade_color.a <= f32::EPSILON {
                return;
            }
            let hidden_right = scroll.max_offset().x + scroll.offset().x;
            let hidden_left = -scroll.offset().x;
            let fade_width = px(TAB_FADE_WIDTH).min(bounds.size.width);
            if hidden_right > px(1.) {
                let fade = gpui::Bounds {
                    origin: gpui::point(bounds.right() - fade_width, bounds.top()),
                    size: gpui::size(fade_width, bounds.size.height),
                };
                window.paint_quad(gpui::fill(
                    fade,
                    gpui::linear_gradient(
                        90.,
                        gpui::linear_color_stop(fade_color.opacity(0.), 0.),
                        gpui::linear_color_stop(fade_color, 1.),
                    ),
                ));
            }
            if hidden_left > px(1.) {
                let fade = gpui::Bounds {
                    origin: bounds.origin,
                    size: gpui::size(fade_width, bounds.size.height),
                };
                window.paint_quad(gpui::fill(
                    fade,
                    gpui::linear_gradient(
                        90.,
                        gpui::linear_color_stop(fade_color, 0.),
                        gpui::linear_color_stop(fade_color.opacity(0.), 1.),
                    ),
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn is_light_tile(tint: gpui::Rgba) -> bool {
    0.2126 * tint.r + 0.7152 * tint.g + 0.0722 * tint.b > TAB_BADGE_DARK_GLYPH_LUMA
}

pub(crate) fn tinted_badge_colors(tint: gpui::Rgba) -> (gpui::Background, Hsla) {
    let ring_shade = if is_light_tile(tint) {
        TAB_BADGE_LIGHT_RING_SHADE
    } else {
        TAB_BADGE_RING_SHADE
    };
    (
        gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(lift_rgb(tint, TAB_BADGE_TINT_SHEEN), 0.),
            gpui::linear_color_stop(scale_rgb(tint, TAB_BADGE_TINT_SHADE), 1.),
        ),
        scale_rgb(tint, ring_shade).into(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BadgeGeometry {
    frame: (gpui::Bounds<Pixels>, Pixels),
    ring: (gpui::Bounds<Pixels>, Pixels),
    body: (gpui::Bounds<Pixels>, Pixels),
    highlight: (gpui::Bounds<Pixels>, gpui::Bounds<Pixels>, Pixels),
    rim: (gpui::Bounds<Pixels>, Pixels),
}

fn badge_geometry(bounds: gpui::Bounds<Pixels>, scale_factor: f32) -> BadgeGeometry {
    let radius = px(TAB_BADGE_RADIUS);
    let clearance = layer_clearance(scale_factor);
    let rim = bounds.inset(clearance);
    let highlight_outer = bounds.inset(clearance * 2.);
    let highlight_inner = gpui::Bounds {
        origin: highlight_outer.origin + gpui::point(px(0.), px(1.)),
        size: gpui::size(
            highlight_outer.size.width,
            highlight_outer.size.height - px(1.),
        ),
    };
    BadgeGeometry {
        frame: (
            bounds.dilate(px(1.) + px(TAB_BADGE_FRAME_WIDTH)),
            radius + px(1.) + px(TAB_BADGE_FRAME_WIDTH),
        ),
        ring: (bounds.dilate(px(1.)), radius + px(1.)),
        body: (bounds, radius),
        highlight: (highlight_outer, highlight_inner, radius - clearance * 2.),
        rim: (rim, radius - clearance),
    }
}

pub(crate) fn paint_badge_tile(
    bounds: gpui::Bounds<Pixels>,
    background: gpui::Background,
    ring: Hsla,
    light: bool,
    window: &mut Window,
) {
    let geometry = badge_geometry(bounds, window.scale_factor());
    let highlight = gpui::white().opacity(TAB_BADGE_HIGHLIGHT_ALPHA);
    let rim = if light {
        gpui::black().opacity(TAB_BADGE_LIGHT_EDGE_ALPHA)
    } else {
        gpui::white().opacity(TAB_BADGE_RIM_ALPHA)
    };
    let (outer, inner, highlight_radius) = geometry.highlight;
    let frame = light
        .then(|| squircle_path(geometry.frame.0, geometry.frame.1))
        .flatten();
    if let Some(frame) = frame {
        window.paint_path(frame, gpui::black().opacity(TAB_BADGE_LIGHT_FRAME_ALPHA));
    }
    let layers = [
        (
            squircle_path(geometry.ring.0, geometry.ring.1),
            gpui::Background::from(if light { gpui::white() } else { ring }),
        ),
        (squircle_path(geometry.body.0, geometry.body.1), background),
        (
            squircle_band_path(outer, inner, highlight_radius),
            highlight.into(),
        ),
        (
            squircle_stroke_path(geometry.rim.0, geometry.rim.1, px(1.)),
            rim.into(),
        ),
    ];
    for (path, fill) in layers {
        if let Some(path) = path {
            window.paint_path(path, fill);
        }
    }
}

fn icon_badge(
    path: &'static str,
    light: bool,
    badge: gpui::Size<Pixels>,
    stretch: gpui::Size<f32>,
) -> AnyElement {
    let bleed = px(if light {
        1. + TAB_BADGE_FRAME_WIDTH
    } else {
        1.
    });
    div()
        .relative()
        .w(badge.width)
        .h(badge.height)
        .flex_none()
        .child(
            div()
                .absolute()
                .top(-bleed)
                .left(-bleed)
                .w(badge.width + bleed * 2.)
                .h(badge.height + bleed * 2.)
                .child(crate::device_svg::stretched_device_svg(path, stretch)),
        )
        .into_any_element()
}

fn sized_badge_tile(
    background: gpui::Background,
    ring: Hsla,
    glyph: AnyElement,
    light: bool,
    badge: gpui::Size<Pixels>,
) -> AnyElement {
    let tile = gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_badge_tile(bounds, background, ring, light, window),
    )
    .size_full();
    div()
        .relative()
        .w(badge.width)
        .h(badge.height)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(div().absolute().inset_0().child(tile))
        .child(glyph)
        .into_any_element()
}

fn dimmed_directory_range(
    label: &str,
    directory_start: Option<usize>,
) -> Option<std::ops::Range<usize>> {
    directory_start
        .filter(|start| *start < label.len() && label.is_char_boundary(*start))
        .map(|start| start..label.len())
}

fn directory_dimmed_label(
    label: String,
    directory_start: Option<usize>,
    directory_color: Hsla,
) -> gpui::StyledText {
    let range = dimmed_directory_range(&label, directory_start);
    gpui::StyledText::new(label).with_highlights(range.map(|range| {
        (
            range,
            gpui::HighlightStyle {
                color: Some(directory_color),
                ..Default::default()
            },
        )
    }))
}

fn truncate_surface_title(raw: &str) -> String {
    if raw.chars().count() <= MAX_SURFACE_TITLE_LEN {
        return raw.to_string();
    }
    let head: String = raw.chars().take(MAX_SURFACE_TITLE_LEN - 1).collect();
    format!("{head}…")
}

pub enum PaneEvent {
    ToggleDetached {
        window: gpui::AnyWindowHandle,
    },
    NewTab,
    OpenNewTabMenu,
    NewTabPreset(crate::app::pane_palette::Preset),
    SurfacesChanged,
    ActiveSurfaceChanged,
    CloseRequested,
    CloseSurfaceRequested(Entity<crate::terminal::TerminalView>),
    CloseViewRequested(gpui::EntityId),
    Split(crate::layout::SplitDirection),
    ToggleZoom,
    ToggleAgentSessions,
    OpenPaneMenu {
        position: Point<Pixels>,
    },
    DropSessionSplit {
        edge: Option<DropEdge>,
        agent: crate::agent_sessions::SessionAgent,
        session_id: String,
        cwd: String,
    },
    DropSurfaceMove {
        source_pane_id: u64,
        surface_id: u64,
        edge: Option<DropEdge>,
    },
}

struct HeaderHoverMotion {
    live_progress: Rc<Cell<f32>>,
    from: f32,
    target: f32,
    epoch: u64,
}

impl HeaderHoverMotion {
    fn new(live_progress: Rc<Cell<f32>>) -> Self {
        Self {
            live_progress,
            from: 0.0,
            target: 0.0,
            epoch: 0,
        }
    }
}

pub struct Pane {
    pub(crate) detached: Option<crate::app::detached_panes::DetachedPanePlacement>,
    pub(crate) restored_layout_id: Option<u64>,
    surfaces: Vec<PaneSurface>,
    active_surface: usize,
    attention: bool,
    errored: bool,
    search_hits: Option<usize>,
    pub zoomed: bool,
    pub workspace_id: u64,
    header_hover_motion: std::collections::HashMap<SharedString, HeaderHoverMotion>,
    tab_scroll: gpui::ScrollHandle,
    new_tab_menu: Option<Vec<crate::app::pane_palette::Preset>>,
    pub cached_config: paneflow_config::schema::PaneFlowConfig,
    backdrop: crate::window_chrome::veil::Backdrop,
    drag_split_direction: Option<DropEdge>,
    overlay_prev_dir: Option<DropEdge>,
    overlay_from: (f32, f32, f32, f32),
    overlay_current: Rc<Cell<(f32, f32, f32, f32)>>,
    overlay_seq: usize,
    overlay_pane_size: Size<Pixels>,
    header_pressed_at: Option<Point<Pixels>>,
    split_focus: SplitFocus,
    dim_from: f32,
    dim_alpha: Rc<Cell<f32>>,
    dim_seq: usize,
    card_frame: crate::layout::CardFrame,
    grid_edges: gpui::Edges<bool>,
    shimmer_drawn: Cell<bool>,
    shimmer_ticker: Option<gpui::Task<()>>,
    tab_bar_width: Rc<Cell<f32>>,
    tab_bar_right: Rc<Cell<f32>>,
    tab_strip_width: Rc<Cell<f32>>,
    tab_bar_identity_width: Rc<Cell<f32>>,
    tab_bar_actions_width: Rc<Cell<f32>>,
}

impl EventEmitter<PaneEvent> for Pane {}

impl Pane {
    pub fn new(terminal: Entity<TerminalView>, workspace_id: u64, cx: &mut Context<Self>) -> Self {
        Self::new_with_surface(PaneSurface::Terminal(terminal), workspace_id, cx)
    }

    pub fn new_with_surface(
        surface: PaneSurface,
        workspace_id: u64,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_surfaces(vec![surface], 0, workspace_id, cx)
    }

    pub fn new_with_surfaces(
        surfaces: Vec<PaneSurface>,
        active_surface: usize,
        workspace_id: u64,
        cx: &mut Context<Self>,
    ) -> Self {
        debug_assert!(!surfaces.is_empty(), "a pane needs at least one surface");
        let cached_config = (*crate::config_snapshot::current(cx)).clone();
        for surface in &surfaces {
            if let PaneSurface::Terminal(t) = surface {
                Self::subscribe_terminal(t, cx);
                Self::apply_terminal_render_config(t, &cached_config, cx);
            }
        }
        let active_surface = active_surface.min(surfaces.len().saturating_sub(1));
        Self {
            surfaces,
            detached: None,
            restored_layout_id: None,
            active_surface,
            attention: false,
            errored: false,
            search_hits: None,
            zoomed: false,
            workspace_id,
            header_hover_motion: std::collections::HashMap::new(),
            tab_scroll: gpui::ScrollHandle::new(),
            new_tab_menu: None,
            cached_config,
            backdrop: crate::window_chrome::veil::Backdrop::THEMED,
            drag_split_direction: None,
            overlay_prev_dir: None,
            overlay_from: (0.0, 0.0, 0.0, 0.0),
            overlay_current: Rc::new(Cell::new((0.0, 0.0, 0.0, 0.0))),
            overlay_seq: 0,
            overlay_pane_size: Size::default(),
            header_pressed_at: None,
            split_focus: SplitFocus::Alone,
            dim_from: 0.0,
            dim_alpha: Rc::new(Cell::new(0.0)),
            dim_seq: 0,
            card_frame: crate::layout::CardFrame::Card,
            grid_edges: gpui::Edges::default(),
            shimmer_drawn: Cell::new(false),
            shimmer_ticker: None,
            tab_bar_width: Rc::new(Cell::new(0.)),
            tab_bar_right: Rc::new(Cell::new(0.)),
            tab_strip_width: Rc::new(Cell::new(0.)),
            tab_bar_identity_width: Rc::new(Cell::new(0.)),
            tab_bar_actions_width: Rc::new(Cell::new(0.)),
        }
    }

    pub fn surface(&self) -> &PaneSurface {
        &self.surfaces[self.active_surface]
    }

    pub(crate) fn is_detached(&self) -> bool {
        self.detached.is_some()
    }

    pub(crate) fn window_title(&self, cx: &App) -> String {
        Self::surface_full_title(self.surface(), cx)
    }

    pub(crate) fn toggle_detached(&self, window: &Window, cx: &mut Context<Self>) {
        cx.emit(PaneEvent::ToggleDetached {
            window: window.window_handle(),
        });
    }

    pub fn surfaces(&self) -> &[PaneSurface] {
        &self.surfaces
    }

    pub fn active_surface_idx(&self) -> usize {
        self.active_surface
    }

    pub(crate) fn reveal_active_surface(&self) {
        self.tab_scroll.scroll_to_item(self.active_surface);
    }

    pub fn can_add_surface(&self) -> bool {
        self.surfaces.len() < MAX_PANE_TABS
    }

    pub(crate) fn project_surfaces(
        &mut self,
        surfaces: Vec<PaneSurface>,
        active: usize,
        cx: &mut Context<Self>,
    ) {
        if surfaces.is_empty() {
            return;
        }
        let same = self.surfaces.len() == surfaces.len()
            && self
                .surfaces
                .iter()
                .zip(&surfaces)
                .all(|(old, new)| old.entity_id() == new.entity_id());
        let mut changed = false;
        if !same {
            for surface in &surfaces {
                let known = self
                    .surfaces
                    .iter()
                    .any(|old| old.entity_id() == surface.entity_id());
                if !known && let PaneSurface::Terminal(terminal) = surface {
                    Self::subscribe_terminal(terminal, cx);
                    Self::apply_terminal_render_config(terminal, &self.cached_config, cx);
                }
            }
            self.surfaces = surfaces;
            changed = true;
        }
        let active = active.min(self.surfaces.len() - 1);
        if active != self.active_surface {
            self.active_surface = active;
            self.tab_scroll.scroll_to_item(active);
            changed = true;
        }
        if changed {
            cx.emit(PaneEvent::SurfacesChanged);
            cx.notify();
        }
    }

    pub fn activate_surface(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.surfaces.len() && idx != self.active_surface {
            self.active_surface = idx;
            self.tab_scroll.scroll_to_item(idx);
            cx.emit(PaneEvent::ActiveSurfaceChanged);
            cx.notify();
        }
    }

    pub(crate) fn close_surface(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.surfaces.len() {
            return;
        }
        if self.surfaces.len() == 1 {
            cx.emit(PaneEvent::CloseRequested);
            return;
        }
        match crate::app::hosted_sessions::surface_terminal(&self.surfaces[idx]) {
            Some(terminal) => cx.emit(PaneEvent::CloseSurfaceRequested(terminal)),
            None => cx.emit(PaneEvent::CloseViewRequested(
                crate::app::layout_bridge::surface_entity(&self.surfaces[idx]),
            )),
        }
    }

    pub fn set_attention(&mut self, attention: bool, cx: &mut Context<Self>) {
        if self.attention != attention {
            self.attention = attention;
            cx.notify();
        }
    }

    pub fn set_errored(&mut self, errored: bool, cx: &mut Context<Self>) {
        if self.errored != errored {
            self.errored = errored;
            cx.notify();
        }
    }

    pub fn set_search_hits(&mut self, hits: Option<usize>, cx: &mut Context<Self>) {
        if self.search_hits != hits {
            self.search_hits = hits;
            cx.notify();
        }
    }

    pub(crate) fn set_split_focus(&mut self, focus: SplitFocus, cx: &mut Context<Self>) {
        if self.split_focus == focus {
            return;
        }
        if self.split_focus.dims() != focus.dims() {
            self.dim_from = self.dim_alpha.get();
            self.dim_seq = self.dim_seq.wrapping_add(1);
        }
        self.split_focus = focus;
        cx.notify();
    }

    fn dimmed(&self) -> bool {
        self.split_focus.dims()
    }

    pub(crate) fn set_card_frame(
        &mut self,
        frame: crate::layout::CardFrame,
        grid_edges: gpui::Edges<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.card_frame != frame || self.grid_edges != grid_edges {
            self.card_frame = frame;
            self.grid_edges = grid_edges;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn card_frame(&self) -> crate::layout::CardFrame {
        self.card_frame
    }

    pub(crate) fn title_band_slot(&self) -> Option<crate::window_chrome::title_band::HeaderSlot> {
        if self.is_detached() {
            return None;
        }
        let outer = match self.card_frame {
            crate::layout::CardFrame::Card
            | crate::layout::CardFrame::Flush(_)
            | crate::layout::CardFrame::Morph { .. } => self.grid_edges,
        };
        crate::window_chrome::title_band::active().map(|band| band.header_slot(outer))
    }

    fn card_shape(&self) -> CardShape {
        if self.is_detached() {
            return CardShape::Squircle(px(10.));
        }
        CardShape::from(self.card_frame)
    }

    pub fn terminals(&self) -> impl Iterator<Item = &Entity<TerminalView>> {
        self.surfaces.iter().filter_map(PaneSurface::as_terminal)
    }

    pub fn apply_config(
        &mut self,
        config: &paneflow_config::schema::PaneFlowConfig,
        cx: &mut Context<Self>,
    ) {
        self.cached_config = config.clone();
        let terminals: Vec<Entity<TerminalView>> = self.terminals().cloned().collect();
        for terminal in terminals {
            Self::apply_terminal_render_config(&terminal, config, cx);
        }
        cx.notify();
    }

    fn apply_terminal_render_config(
        terminal: &Entity<TerminalView>,
        config: &paneflow_config::schema::PaneFlowConfig,
        cx: &mut Context<Self>,
    ) {
        let integrated_glyphs_enabled = config
            .terminal
            .as_ref()
            .is_none_or(|terminal| terminal.resolved_integrated_glyphs());
        let color_emoji_enabled = config
            .terminal
            .as_ref()
            .is_none_or(|terminal| terminal.resolved_color_emoji());
        let minimum_contrast = config.terminal.as_ref().map_or_else(
            || paneflow_config::schema::TerminalConfig::default().resolved_minimum_contrast(),
            paneflow_config::schema::TerminalConfig::resolved_minimum_contrast,
        );
        let cursor_color_override = config
            .terminal
            .as_ref()
            .and_then(|terminal| terminal.cursor_color.as_deref())
            .and_then(crate::terminal::view::hsla_from_hex_color);
        let option_as_meta = config
            .option_as_meta
            .unwrap_or_else(crate::keys::default_option_as_meta);
        terminal.update(cx, |terminal, cx| {
            terminal.set_option_as_meta(option_as_meta);
            terminal.set_integrated_glyphs_enabled(integrated_glyphs_enabled, cx);
            terminal.set_color_emoji_enabled(color_emoji_enabled, cx);
            terminal.set_minimum_contrast(minimum_contrast, cx);
            terminal.set_cursor_color_override(cursor_color_override, cx);
            cx.notify();
        });
    }

    pub fn contains_terminal(&self, terminal: &Entity<TerminalView>) -> bool {
        self.terminals().any(|t| t == terminal)
    }

    fn subscribe_terminal(terminal: &Entity<TerminalView>, cx: &mut Context<Self>) {
        cx.subscribe(terminal, |_, _, event: &TerminalEvent, cx| match event {
            TerminalEvent::ChildExited
            | TerminalEvent::TitleChanged
            | TerminalEvent::RemoteSessionMissing
            | TerminalEvent::HostLinkResolved => {
                cx.notify();
            }
            TerminalEvent::CwdChanged(_)
            | TerminalEvent::ActivityBurst
            | TerminalEvent::ServiceDetected(_)
            | TerminalEvent::SelectionCopied
            | TerminalEvent::Notice(_)
            | TerminalEvent::OpenMarkdownPath(_)
            | TerminalEvent::OpenCodePath { .. }
            | TerminalEvent::PickCodePath { .. }
            | TerminalEvent::TreeFileDropped { .. }
            | TerminalEvent::FontZoomChanged
            | TerminalEvent::FleetSearchRequested { .. }
            | TerminalEvent::ProgramNotification { .. }
            | TerminalEvent::AgentSessionChanged
            | TerminalEvent::ShellPromptReady => {}
        })
        .detach();
    }

    fn surface_full_title(surface: &PaneSurface, cx: &App) -> String {
        match surface {
            PaneSurface::Markdown(md) => md.read(cx).title().to_string(),
            PaneSurface::Terminal(t) => Self::terminal_surface_title(t, cx),
        }
    }

    fn surface_title(surface: &PaneSurface, cx: &App) -> String {
        truncate_surface_title(&Self::surface_full_title(surface, cx))
    }

    pub(crate) fn terminal_pane_text(
        terminal: &Entity<TerminalView>,
        cx: &App,
    ) -> crate::pane_text::PaneText {
        crate::pane_text::of_terminal(
            &terminal.read(cx).terminal,
            crate::pane_text::prefer_generated_titles(cx),
        )
    }

    pub(crate) fn terminal_surface_title(terminal: &Entity<TerminalView>, cx: &App) -> String {
        Self::terminal_pane_text(terminal, cx).text
    }

    fn action_button(
        &self,
        id: &'static str,
        label: &'static str,
        icon_path: &'static str,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = pane_colors();
        self.action_button_shell(
            SharedString::from(id),
            label,
            gpui::svg()
                .path(icon_path)
                .size(px(ACTION_ICON_SIZE))
                .flex_none()
                .text_color(ui.text_muted_color)
                .into_any_element(),
            ui.text_muted_color,
            Some(ui.text_color),
            handler,
            cx,
        )
    }

    fn hover_motion_snapshot(&self, id: &SharedString) -> (Rc<Cell<f32>>, f32, f32, u64) {
        self.header_hover_motion
            .get(id)
            .map(|motion| {
                (
                    motion.live_progress.clone(),
                    motion.from,
                    motion.target,
                    motion.epoch,
                )
            })
            .unwrap_or_else(|| (Rc::new(Cell::new(0.0)), 0.0, 0.0, 0))
    }

    fn set_header_hover_target(
        &mut self,
        id: &SharedString,
        live_progress: &Rc<Cell<f32>>,
        target: f32,
    ) -> bool {
        let motion = self
            .header_hover_motion
            .entry(id.clone())
            .or_insert_with(|| HeaderHoverMotion::new(live_progress.clone()));
        if motion.target == target {
            return false;
        }

        motion.from = motion.live_progress.get();
        motion.target = target;
        motion.epoch = motion.epoch.saturating_add(1);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn header_button_shell(
        &self,
        id: SharedString,
        label: &'static str,
        icon: AnyElement,
        size: gpui::Size<Pixels>,
        base_tint: Hsla,
        hover_tint: Option<Hsla>,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (live_progress, from, target, epoch) = self.hover_motion_snapshot(&id);

        let hover_id = id.clone();
        let hover_live_progress = live_progress.clone();
        let mouse_up_id = id.clone();
        let mouse_up_live_progress = live_progress.clone();
        let mouse_up_out_id = id.clone();
        let mouse_up_out_live_progress = live_progress.clone();
        let hover_background = crate::app::constants::icon_button_background();
        let button = div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .accessible_control(gpui::accesskit::Role::Button, label)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(size.width)
            .h(size.height)
            .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                let target = if *hovered { 1.0 } else { 0.0 };
                if this.set_header_hover_target(&hover_id, &hover_live_progress, target) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    if this.set_header_hover_target(&mouse_up_id, &mouse_up_live_progress, 1.0) {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    if this.set_header_hover_target(
                        &mouse_up_out_id,
                        &mouse_up_out_live_progress,
                        0.0,
                    ) {
                        cx.notify();
                    }
                }),
            )
            .on_activate(move |e, w, cx| handler(e, w, cx))
            .active(|style| style.opacity(0.82));

        let visual = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(base_tint)
            .child(icon);

        let distance = (target - from).abs();
        let visual =
            if !header_hover_animates(epoch, distance, crate::ui_primitives::reduce_motion()) {
                live_progress.set(target);
                let tint = hover_tint
                    .map(|hover_tint| base_tint.blend(hover_tint.opacity(target)))
                    .unwrap_or(base_tint);
                visual.text_color(tint).into_any_element()
            } else {
                let animation_id = SharedString::from(format!("pane-action-hover-{id}-{epoch}"));
                let duration = Duration::from_secs_f32(
                    Duration::from_millis(HEADER_HOVER_MS).as_secs_f32() * distance,
                );
                visual
                    .with_animation(
                        animation_id,
                        Animation::new(duration).with_easing(ease_out_quint()),
                        move |visual, delta| {
                            let progress = (from + (target - from) * delta).clamp(0.0, 1.0);
                            live_progress.set(progress);
                            let tint = hover_tint
                                .map(|hover_tint| base_tint.blend(hover_tint.opacity(progress)))
                                .unwrap_or(base_tint);
                            visual.text_color(tint)
                        },
                    )
                    .into_any_element()
            };

        button
            .rounded(crate::ui_primitives::icon_button_radius(
                size.width.min(size.height),
            ))
            .hover(move |style| style.bg(hover_background))
            .child(visual)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn action_button_shell(
        &self,
        id: SharedString,
        label: &'static str,
        icon: AnyElement,
        base_tint: Hsla,
        hover_tint: Option<Hsla>,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.header_button_shell(
            id,
            label,
            icon,
            gpui::size(px(ACTION_BUTTON_WIDTH), px(ACTION_BUTTON_HEIGHT)),
            base_tint,
            hover_tint,
            handler,
            cx,
        )
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(PaneEvent::CloseRequested);
    }

    pub(crate) fn header_pressed_at(&self) -> Option<Point<Pixels>> {
        self.header_pressed_at
    }

    fn apply_drag_edge(
        &mut self,
        bounds: gpui::Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let w = bounds.size.width.as_f32();
        let h = bounds.size.height.as_f32();
        let x = (pos.x - bounds.left()).as_f32();
        let y = (pos.y - bounds.top()).as_f32();
        let edge = compute_drop_edge(w, h, x, y, SPLIT_EDGE_BAND);
        self.apply_drag_region(bounds, edge, cx);
    }

    fn apply_drag_region(
        &mut self,
        bounds: gpui::Bounds<Pixels>,
        edge: Option<DropEdge>,
        cx: &mut Context<Self>,
    ) {
        let w = bounds.size.width.as_f32();
        let h = bounds.size.height.as_f32();
        self.overlay_pane_size = bounds.size;
        if self.drag_split_direction != edge {
            let live = self.overlay_current.get();
            self.overlay_from = if live.2 > 0.0 && live.3 > 0.0 {
                live
            } else {
                split_rect(self.overlay_prev_dir, w, h)
            };
            self.overlay_prev_dir = self.drag_split_direction;
            self.drag_split_direction = edge;
            self.overlay_seq = self.overlay_seq.wrapping_add(1);
            cx.notify();
        }
    }

    fn sync_shimmer_clock(&mut self, cx: &mut Context<Self>) {
        if !self.shimmer_drawn.replace(false) {
            self.shimmer_ticker = None;
            return;
        }
        if self.shimmer_ticker.is_some() {
            return;
        }
        self.shimmer_ticker = Some(cx.spawn(async move |pane, cx| {
            loop {
                let executor = cx.background_executor().clone();
                let elapsed = executor.now().saturating_duration_since(
                    crate::ui_primitives::animation_clock::animation_epoch(),
                );
                executor
                    .timer(crate::ui_primitives::shimmer::until_next_shimmer_frame(
                        elapsed,
                    ))
                    .await;
                if pane.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn active_terminal_opt(&self) -> Option<&Entity<TerminalView>> {
        self.surface().as_terminal()
    }

    fn render_header(
        &self,
        show_actions: bool,
        content_group: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ui = pane_colors();

        let has_attention = self.attention;
        let has_errored = self.errored;
        let status_dot = pane_status_label(has_errored, has_attention).map(|label| {
            let marker = div()
                .id("pane-status-marker")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .accessible_control(gpui::accesskit::Role::Image, label);
            if has_errored {
                marker
                    .size(px(12.0))
                    .child(
                        svg()
                            .size(px(12.0))
                            .flex_none()
                            .path("icons/triangle-alert.svg")
                            .text_color(ui.danger_color),
                    )
                    .into_any_element()
            } else {
                marker
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(ui.conflict_color)
                    .into_any_element()
            }
        });

        let leading_slots: u8 = u8::from(has_errored || has_attention);
        let progress = self
            .surface()
            .as_terminal()
            .filter(|_| leading_slots < 2)
            .and_then(|terminal| header_chip(&terminal.read(cx).terminal));
        let progress_chip = progress.as_ref().map(|(tone, label)| {
            let chip = div()
                .flex_none()
                .px(px(4.))
                .rounded(px(3.))
                .bg(ui.surface_hover_color)
                .text_size(px(9.))
                .text_color(if *tone == ChipTone::Error {
                    ui.danger_color
                } else {
                    ui.text_muted_color
                });
            if *tone == ChipTone::Working
                && !self.dimmed()
                && !crate::ui_primitives::reduce_motion()
            {
                self.shimmer_drawn.set(true);
                chip.child(crate::ui_primitives::shimmer::shimmer_text(
                    label.clone(),
                    ui.text_muted_color,
                    ui.text_color,
                    label.clone(),
                ))
                .into_any_element()
            } else {
                chip.child(label.clone()).into_any_element()
            }
        });

        let match_badge = {
            let slots_used: u8 = leading_slots + u8::from(progress.is_some());
            self.surface()
                .as_terminal()
                .and(self.search_hits)
                .filter(|count| *count > 0 && slots_used < 2)
                .map(|count| {
                    div()
                        .flex_none()
                        .px(px(4.))
                        .rounded(px(3.))
                        .bg(ui.surface_hover_color)
                        .text_size(px(9.))
                        .text_color(ui.accent_color)
                        .child(search_hits_label(count))
                        .into_any_element()
                })
        };

        let has_identity = status_dot.is_some() || progress_chip.is_some() || match_badge.is_some();
        if !has_identity {
            self.tab_bar_identity_width.set(0.);
        }
        let identity = has_identity.then(|| {
            div()
                .id("pane-header-identity")
                .relative()
                .child(width_probe(self.tab_bar_identity_width.clone()))
                .flex()
                .flex_row()
                .items_center()
                .min_w_0()
                .max_w_full()
                .h_full()
                .gap(px(HEADER_GAP))
                .overflow_x_hidden()
                .text_color(ui.text_muted_color)
                .on_click(cx.listener(|this, _e: &ClickEvent, window, cx| {
                    this.focus_handle(cx).focus(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }))
                .children(status_dot)
                .children(progress_chip)
                .children(match_badge)
        });

        div()
            .id("pane-header")
            .group(HEADER_GROUP)
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .h_full()
            .pr(px(SECTION_PX))
            .gap(px(HEADER_GAP))
            .overflow_hidden()
            .when(
                self.title_band_slot().is_some_and(|slot| slot.in_band),
                |header| header.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _window, _cx| {
                    this.header_pressed_at = Some(e.position);
                }),
            )
            .on_drag(
                PaneDrag {
                    pane_id: cx.entity().entity_id().as_u64(),
                },
                |_drag, _offset, _window, cx| cx.new(|_| PaneDragCarrier),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_this, e: &MouseDownEvent, _window, cx| {
                    cx.emit(PaneEvent::OpenPaneMenu {
                        position: e.position,
                    });
                    cx.stop_propagation();
                }),
            )
            .children(identity)
            .children(show_actions.then(|| {
                div()
                    .flex_none()
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(HEADER_GAP))
                    .h_full()
                    .when(self.dimmed(), |element| {
                        hide_until_hover(element, content_group)
                    })
                    .child(self.render_end_section(cx))
                    .child(width_probe(self.tab_bar_actions_width.clone()))
            }))
    }

    pub(crate) fn open_new_tab_menu(
        &mut self,
        presets: Vec<crate::app::pane_palette::Preset>,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_menu = Some(presets);
        cx.notify();
    }

    pub(crate) fn close_new_tab_menu(&mut self, cx: &mut Context<Self>) {
        if self.new_tab_menu.take().is_some() {
            cx.notify();
        }
    }

    fn render_new_tab_menu(
        &self,
        pane_id: u64,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let presets = self.new_tab_menu.as_ref()?;
        let (button_width, button_height, button_inset) = if self.is_detached() {
            (32., 32., 7.)
        } else {
            (ACTION_BUTTON_WIDTH, ACTION_BUTTON_HEIGHT, 0.)
        };
        let digits = NEW_TAB_DIGIT_MNEMONICS
            .iter()
            .copied()
            .map(Some)
            .chain(std::iter::repeat(None));
        let rows = presets
            .iter()
            .zip(digits)
            .enumerate()
            .map(|(index, (preset, digit))| {
                let item = new_tab_menu_item(pane_id, index, preset);
                match digit {
                    Some(digit) => item.mnemonic(digit),
                    None => item,
                }
            });
        let menu = ActionMenu::new().items(rows);
        let handlers = MenuHandlers {
            activate: Rc::new(cx.listener(
                |this, preset: &crate::app::pane_palette::Preset, _window, cx| {
                    this.close_new_tab_menu(cx);
                    cx.emit(PaneEvent::NewTabPreset(preset.clone()));
                },
            )),
            dismiss: Rc::new(cx.listener(|this, _: &(), _window, cx| {
                this.close_new_tab_menu(cx);
            })),
        };
        Some(
            deferred(crate::ui_primitives::menu_reveal(
                SharedString::from(format!("pane-{pane_id}-new-tab-menu-reveal")),
                div()
                    .absolute()
                    .top(px(button_height + 8.))
                    .left(px(button_inset + button_width))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .occlude()
                            .child(menu.element(
                                SharedString::from(format!("pane-{pane_id}-new-tab-menu")),
                                handlers,
                                ui,
                            )),
                    ),
            ))
            .with_priority(4)
            .into_any_element(),
        )
    }

    pub(crate) fn render_tab_bar(
        &self,
        unified_background: Option<gpui::Hsla>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let unified = unified_background.is_some();
        let ui = pane_colors();
        let pane_id = cx.entity().entity_id().as_u64();
        let rail_hover = crate::app::constants::sidebar_tab_hover_background();
        let button_hover = crate::app::constants::icon_button_background();
        let rail_active = crate::app::constants::sidebar_tab_active_background();
        let content_group = SharedString::from(format!("pane-content-{pane_id}"));
        let chip_radius = self.card_shape().tab_chip_radius();
        let band_slot = self.title_band_slot().filter(|_| unified);
        let detached = self.is_detached();
        let (pad_left, pad_right) = if !unified {
            (SECTION_PX, SECTION_PX)
        } else if let Some(slot) = band_slot {
            let bar_right = self.tab_bar_right.get();
            let trailing =
                if slot.trailing > 0. && slot.trailing_controls_left > 0. && bar_right > 0. {
                    (crate::window_chrome::title_band::actions_trailing_inset(
                        slot.trailing_controls_left,
                        bar_right,
                        ACTION_BUTTON_WIDTH,
                        ACTION_GAP,
                    ) - SECTION_PX)
                        .max(0.)
                } else {
                    2. + slot.trailing
                };
            (unified_tab_bar_inset() + slot.leading, trailing)
        } else if detached {
            (0., 2.)
        } else {
            (unified_tab_bar_inset(), 2.)
        };
        let fit = if unified && self.tab_bar_width.get() > 0. {
            let reattach_width = if detached {
                DETACHED_TAB_BUTTON_SIZE + DETACHED_REATTACH_MARGIN + TAB_BAR_GAP
            } else {
                0.
            };
            let new_tab_width = if !self.can_add_surface() {
                0.
            } else if detached {
                DETACHED_TAB_BUTTON_SIZE + 2. * DETACHED_NEW_TAB_MARGIN + TAB_BAR_GAP
            } else {
                ACTION_BUTTON_WIDTH + TAB_BAR_GAP
            };
            let identity_width = self.tab_bar_identity_width.get();
            let header_base_width = if detached {
                0.
            } else if identity_width > 0. {
                TAB_BAR_GAP + identity_width + SECTION_PX
            } else {
                TAB_BAR_GAP + SECTION_PX
            };
            let actions_width = if detached {
                0.
            } else {
                TAB_BAR_DIVIDER_WIDTH
                    + 2. * TAB_BAR_DIVIDER_MARGIN
                    + TAB_BAR_GAP
                    + HEADER_GAP
                    + self.tab_bar_actions_width.get()
            };
            fit_tab_bar(
                self.tab_bar_width.get()
                    - pad_left
                    - pad_right
                    - reattach_width
                    - header_base_width,
                new_tab_width,
                actions_width,
            )
        } else {
            TabBarFit {
                actions: true,
                new_tab: true,
                label: true,
            }
        };

        let mut strip = tab_list(div().id("pane-tab-strip"), PANE_TABS_LABEL)
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .gap(px(TAB_BAR_GAP))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll);

        let count = self.surfaces.len();
        for (index, surface) in self.surfaces.iter().enumerate() {
            let active = index == self.active_surface;
            let sandboxed = match surface {
                PaneSurface::Terminal(terminal) => terminal.read(cx).sandbox_request().is_some(),
                _ => false,
            };
            let (title, directory_start) = match surface {
                PaneSurface::Terminal(terminal) => {
                    let text = Self::terminal_pane_text(terminal, cx);
                    (text.text, text.directory_start)
                }
                PaneSurface::Markdown(_) => (Self::surface_full_title(surface, cx), None),
            };
            let full_title = if sandboxed {
                format!("{title}\n{SANDBOXED_TAB_TOOLTIP}")
            } else {
                title.clone()
            };
            let label = truncate_surface_title(&title);
            let (resting, hovered) = if active {
                (Some(rail_active), None)
            } else {
                (None, Some(rail_hover))
            };
            let text = if active {
                active_pane_tab_text(ui.text_color, ui.background.l > 0.5)
            } else {
                ui.text_muted_color
            };
            let text = if self.dimmed() {
                text.opacity(UNFOCUSED_PANE_TITLE_ALPHA)
            } else {
                text
            };
            let group = SharedString::from(format!("pane-{pane_id}-tab-{index}-group"));
            let reveal_close = unified && pane_tab_reveals_close();
            let chip_id = SharedString::from(format!("pane-{pane_id}-tab-{index}"));
            let chip = if unified {
                let chip = if reveal_close {
                    let fill_id = SharedString::from(format!("{chip_id}-hover-fill"));
                    unified_tab_frame(chip_id, group.clone(), chip_radius)
                        .child(rounded_tab_hover_fill(fill_id, chip_radius))
                } else {
                    unified_tab_chip(
                        chip_id,
                        group.clone(),
                        active,
                        pane_tab_fills_active(),
                        chip_radius,
                    )
                }
                .debug_selector(move || format!("pane-tab-{index}"));
                if fit.label {
                    chip.max_w(px(UNIFIED_TAB_WIDTH))
                        .min_w(px(UNIFIED_TAB_MIN_WIDTH))
                } else {
                    chip.w(px(UNIFIED_TAB_ICON_ONLY_WIDTH))
                        .px(px(UNIFIED_TAB_ICON_ONLY_INSET))
                        .justify_center()
                }
            } else {
                squircle_skin(
                    div()
                        .id(chip_id)
                        .flex_none()
                        .h(px(TAB_BAR_HEIGHT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(8.))
                        .pr(px(4.))
                        .cursor(gpui::CursorStyle::Arrow),
                    group.clone(),
                    crate::ui_primitives::ROW_RADIUS,
                    resting,
                    hovered,
                )
            };
            let chip = expose_tab(
                chip,
                title.clone(),
                TabPlace {
                    index,
                    count,
                    selected: active,
                },
            )
            .when(sandboxed, |chip| {
                chip.aria_description(SANDBOXED_TAB_TOOLTIP)
            });
            let chip = if count == 1 {
                chip.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _window, _cx| {
                        this.header_pressed_at = Some(e.position);
                    }),
                )
                .on_drag(PaneDrag { pane_id }, |_drag, _offset, _window, cx| {
                    cx.new(|_| PaneDragCarrier)
                })
            } else {
                chip.on_drag(
                    SurfaceDrag {
                        pane_id,
                        surface_id: surface.entity_id(),
                        title: Self::surface_title(surface, cx).into(),
                        icon: surface.kind_icon().into(),
                    },
                    |drag, _, _, cx| {
                        cx.new(|_| DragPreview {
                            title: drag.title.clone(),
                            icon: drag.icon.clone(),
                        })
                    },
                )
            };
            let chip = chip
                .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.activate_surface(index, cx);
                    this.focus_handle(cx).focus(window, cx);
                    cx.stop_propagation();
                }))
                .delayed_tooltip(crate::ui_primitives::text_tooltip(full_title))
                .child({
                    let icon = match (unified, surface) {
                        (true, PaneSurface::Terminal(terminal)) => div()
                            .flex_none()
                            .debug_selector(move || format!("pane-tab-badge-{index}"))
                            .child(tab_badge(terminal.read(cx).terminal.detected_agent))
                            .into_any_element(),
                        (true, _) => unified_tab_icon(surface.kind_icon(), ui.text_muted_color),
                        (false, _) => svg()
                            .size(px(TAB_ICON_SIZE))
                            .flex_none()
                            .path(surface.kind_icon())
                            .text_color(ui.text_muted_color)
                            .into_any_element(),
                    };
                    if reveal_close {
                        move_glyph_on_hover(icon, &group, ui.text_color)
                    } else {
                        icon
                    }
                })
                .children(fit.label.then(|| {
                    if unified {
                        unified_tab_label(text)
                            .when(reveal_close, |label| label.ml(px(ROUNDED_TAB_GAP)))
                            .when(!active, |label| {
                                label.group_hover(group.clone(), |style| {
                                    style.text_color(ui.text_color)
                                })
                            })
                            .child(directory_dimmed_label(
                                title.clone(),
                                directory_start,
                                ui.text_muted_color,
                            ))
                    } else {
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(crate::ui_primitives::BODY)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(text)
                            .child(directory_dimmed_label(
                                label.clone(),
                                directory_start,
                                ui.text_muted_color,
                            ))
                    }
                }))
                .children((fit.label && sandboxed).then(|| {
                    div()
                        .flex_none()
                        .when(reveal_close, |marker| marker.ml(px(ROUNDED_TAB_GAP)))
                        .child(sandbox_tab_marker(ui.text_muted_color))
                }));
            let close_id = SharedString::from(format!("pane-{pane_id}-tab-close-{index}"));
            let close_pill = unified && chip_radius.is_none();
            let close_title = title.clone();
            let close_glyph = px(if unified {
                UNIFIED_TAB_CLOSE_GLYPH_SIZE
            } else {
                TAB_CLOSE_GLYPH_SIZE
            });
            let close_color = ui.text_muted_color;
            let on_close = cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.close_surface(index, cx);
                cx.stop_propagation();
            });
            let close = fit.label.then_some(move |progress: f32| {
                tab_close_button(close_id, close_pill, &close_title)
                    .debug_selector(move || format!("pane-tab-close-{index}"))
                    .on_activate(on_close)
                    .child(
                        gpui::svg()
                            .path("icons/close.svg")
                            .size(close_glyph)
                            .flex_none()
                            .text_color(close_color)
                            .with_transformation(tab_close_glyph_reveal(progress)),
                    )
            });
            let chip = if reveal_close {
                revealing_pane_tab(chip, close.map(|close| Box::new(close) as TabCloseBuilder))
                    .into_any_element()
            } else {
                chip.children(close.map(|close| {
                    close(1.).when(!(unified && active), |button| {
                        hide_until_hover(button, &group)
                    })
                }))
                .into_any_element()
            };
            strip = strip.child(chip);
        }

        let fade_color = if let Some(background) = unified_background {
            background
        } else {
            pane_card_background(&crate::theme::active_palette(), self.backdrop, true)
        };
        let fades = tab_strip_fades(self.tab_scroll.clone(), fade_color);

        let mut bar = div()
            .id("pane-tab-bar")
            .debug_selector(|| "pane-tab-bar".into())
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(if unified {
                band_slot
                    .and_then(|slot| slot.height)
                    .unwrap_or(crate::app::constants::pane_header_height())
            } else {
                TAB_BAR_HEIGHT + TAB_BAR_BOTTOM_INSET
            }))
            .pb(px(if unified { 0. } else { TAB_BAR_BOTTOM_INSET }))
            .pl(px(pad_left))
            .pr(px(pad_right))
            .gap(px(TAB_BAR_GAP))
            .relative()
            .overflow_hidden()
            .child(width_probe(self.tab_bar_width.clone()))
            .child(right_edge_probe(self.tab_bar_right.clone()));

        if unified && self.is_detached() {
            bar = bar.child(
                crate::ui_primitives::icon_button_frame(
                    div()
                        .id(SharedString::from(format!("pane-{pane_id}-tab-reattach")))
                        .mr(px(DETACHED_REATTACH_MARGIN))
                        .cursor(gpui::CursorStyle::Arrow),
                    gpui::size(px(DETACHED_TAB_BUTTON_SIZE), px(DETACHED_TAB_BUTTON_SIZE)),
                    button_hover,
                    false,
                )
                .delayed_tooltip(crate::ui_primitives::text_tooltip("Return to workspace"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle_detached(window, cx);
                    cx.stop_propagation();
                }))
                .child(
                    gpui::svg()
                        .path("icons/dock-pane.svg")
                        .size(px(20.))
                        .flex_none()
                        .text_color(ui.text_muted_color),
                ),
            );
        }

        bar = bar.child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(strip)
                .child(fades)
                .child(keep_active_tab_in_view(
                    self.tab_scroll.clone(),
                    self.active_surface,
                    self.tab_strip_width.clone(),
                )),
        );

        if self.can_add_surface() && fit.new_tab {
            let menu_open = self.new_tab_menu.is_some();
            let new_tab_button = div()
                .id(SharedString::from(format!("pane-{pane_id}-tab-new")))
                .flex_none()
                .size(px(TAB_BAR_HEIGHT))
                .when(unified && self.is_detached(), |button| {
                    button
                        .size(px(DETACHED_TAB_BUTTON_SIZE))
                        .mx(px(DETACHED_NEW_TAB_MARGIN))
                })
                .when(!self.is_detached(), |button| {
                    button
                        .w(px(ACTION_BUTTON_WIDTH))
                        .h(px(ACTION_BUTTON_HEIGHT))
                        .when(self.dimmed(), |element| {
                            hide_until_hover(element, &content_group)
                        })
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor(gpui::CursorStyle::Arrow)
                .rounded(crate::ui_primitives::icon_button_radius(px(
                    ACTION_BUTTON_HEIGHT,
                )))
                .hover(move |style| style.bg(button_hover))
                .map(|button| expose_new_tab_button(button, menu_open))
                .when(self.new_tab_menu.is_none(), |button| {
                    button.delayed_tooltip(crate::ui_primitives::text_tooltip(NEW_PANE_TAB_LABEL))
                })
                .when(unified, |button| {
                    button.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                        if menu_open {
                            this.new_tab_menu = None;
                            cx.notify();
                        } else {
                            cx.emit(PaneEvent::OpenNewTabMenu);
                        }
                        cx.stop_propagation();
                    }),
                )
                .on_activate(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    if menu_open {
                        this.new_tab_menu = None;
                        cx.notify();
                    } else {
                        cx.emit(PaneEvent::NewTab);
                    }
                    cx.stop_propagation();
                }))
                .child(
                    gpui::svg()
                        .path("icons/plus.svg")
                        .size(px(if unified && self.is_detached() {
                            20.
                        } else {
                            ACTION_ICON_SIZE
                        }))
                        .flex_none()
                        .text_color(ui.text_muted_color),
                );
            bar = bar.child(
                div()
                    .relative()
                    .flex_none()
                    .child(new_tab_button)
                    .children(self.render_new_tab_menu(pane_id, ui, cx)),
            );
        }

        if !self.is_detached() {
            bar = bar
                .children(fit.actions.then(|| {
                    div()
                        .flex_none()
                        .w(px(TAB_BAR_DIVIDER_WIDTH))
                        .h(px(16.))
                        .mx(px(TAB_BAR_DIVIDER_MARGIN))
                        .when(self.dimmed(), |element| {
                            hide_until_hover(element, &content_group)
                        })
                        .bg(ui.divider_color)
                }))
                .child(div().h_full().flex_none().child(self.render_header(
                    fit.actions,
                    &content_group,
                    cx,
                )));
        }
        Some(bar.into_any_element())
    }

    fn render_end_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let end_section = div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .h_full()
            .gap(px(0.));

        let detach = div().id("pane-detach-control").child(self.action_button(
            "pane-btn-detach",
            if self.is_detached() {
                "Return to workspace"
            } else {
                "Detach pane into a window"
            },
            if self.is_detached() {
                "icons/dock-pane.svg"
            } else {
                "icons/detach-pane.svg"
            },
            cx.listener(|this, _, window, cx| {
                this.toggle_detached(window, cx);
                cx.stop_propagation();
            }),
            cx,
        ));
        if self.is_detached() {
            return end_section.child(detach);
        }

        let action_cluster = div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .h_full()
            .gap(px(ACTION_GAP))
            .child(self.action_button(
                "pane-btn-split-v",
                "Split right",
                "icons/split_vertical.svg",
                cx.listener(|_this, _, _window, cx| {
                    cx.emit(PaneEvent::Split(crate::layout::SplitDirection::Vertical));
                }),
                cx,
            ))
            .child(self.action_button(
                "pane-btn-split-h",
                "Split down",
                "icons/split_horizontal.svg",
                cx.listener(|_this, _, _window, cx| {
                    cx.emit(PaneEvent::Split(crate::layout::SplitDirection::Horizontal));
                }),
                cx,
            ))
            .child(detach)
            .child(self.action_button(
                "pane-btn-maximize",
                if self.zoomed {
                    "Restore pane"
                } else {
                    "Maximize pane"
                },
                if self.zoomed {
                    "icons/minimize-2.svg"
                } else {
                    "icons/maximize-2.svg"
                },
                cx.listener(|this, _, window, cx| {
                    this.focus_handle(cx).focus(window, cx);
                    cx.emit(PaneEvent::ToggleZoom);
                    cx.stop_propagation();
                }),
                cx,
            ))
            .child(self.action_button(
                "pane-btn-close",
                "Close pane",
                "icons/close.svg",
                cx.listener(|_this, _, _window, cx| {
                    cx.emit(PaneEvent::CloseRequested);
                    cx.stop_propagation();
                }),
                cx,
            ));

        end_section.child(action_cluster)
    }
}

impl Focusable for Pane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.surface() {
            PaneSurface::Terminal(t) => t.read(cx).focus_handle(cx),
            PaneSurface::Markdown(m) => m.read(cx).focus_handle(cx),
        }
    }
}

fn cached_surface_style() -> StyleRefinement {
    StyleRefinement::default().size_full()
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.backdrop = crate::window_chrome::frame_backdrop(&self.cached_config, window);
        let terminal_selected = matches!(self.surface(), PaneSurface::Terminal(_));
        let body = match self.surface() {
            PaneSurface::Terminal(t) => {
                crate::ui_primitives::view_cache::cached_view(t.clone(), cached_surface_style())
                    .into_any_element()
            }
            PaneSurface::Markdown(m) => m.clone().into_any_element(),
        };
        let theme = crate::theme::active_palette();
        let card_background = pane_card_background(&theme, self.backdrop, terminal_selected);

        let dim_target = if self.dimmed() {
            self.cached_config.resolved_unfocused_pane_dim_alpha()
        } else {
            0.0
        };
        let dim_fill = theme.background;
        let card_shape = self.card_shape();
        let dim_from = self.dim_from;
        let dim_live = self.dim_alpha.clone();
        let dim_layer = (dim_target > PANE_DIM_EPSILON || self.dim_alpha.get() > PANE_DIM_EPSILON)
            .then(|| {
                let distance = (dim_target - dim_from).abs();
                if self.dim_seq == 0 || distance <= f32::EPSILON {
                    dim_live.set(dim_target);
                    return card_shape.overlay(dim_fill.opacity(dim_target));
                }
                let anim_id = SharedString::from(format!(
                    "pane-dim-{}-{}",
                    cx.entity().entity_id().as_u64(),
                    self.dim_seq
                ));
                let duration = Duration::from_secs_f32(
                    Duration::from_millis(PANE_DIM_FADE_MS).as_secs_f32() * distance,
                );
                div()
                    .absolute()
                    .inset_0()
                    .with_animation(
                        anim_id,
                        Animation::new(duration).with_easing(ease_out_quint()),
                        move |layer, delta| {
                            let alpha =
                                (dim_from + (dim_target - dim_from) * delta).clamp(0.0, 1.0);
                            dim_live.set(alpha);
                            layer.child(card_shape.overlay(dim_fill.opacity(alpha)))
                        },
                    )
                    .into_any_element()
            });

        let group_name =
            SharedString::from(format!("pane-content-{}", cx.entity().entity_id().as_u64()));

        let (cw, ch) = (
            self.overlay_pane_size.width.as_f32(),
            self.overlay_pane_size.height.as_f32(),
        );
        let from_rect = self.overlay_from;
        let to_rect = split_rect(self.drag_split_direction, cw, ch);
        let live_rect = self.overlay_current.clone();
        let overlay_anim_id = SharedString::from(format!(
            "pane-overlay-{}-{}",
            cx.entity().entity_id().as_u64(),
            self.overlay_seq
        ));

        let overlay_blue = Hsla::from(rgb(DROP_OVERLAY_BLUE));
        let swap_tint = pane_colors().text_color;
        let session_veil = div()
            .absolute()
            .inset_0()
            .invisible()
            .group_drag_over::<SessionDrag>(group_name.clone(), |s| s.visible())
            .child(card_shape.drop_veil(
                card_background,
                overlay_blue.opacity(DROP_OVERLAY_BACKGROUND_ALPHA),
                overlay_blue,
            ))
            .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                let edge = this.drag_split_direction.take();
                cx.emit(PaneEvent::DropSessionSplit {
                    edge,
                    agent: drag.agent,
                    session_id: drag.session_id.clone(),
                    cwd: drag.cwd.clone(),
                });
                cx.notify();
            }));
        let move_veil = div()
            .absolute()
            .inset_0()
            .invisible()
            .group_drag_over::<SurfaceDrag>(group_name.clone(), |s| s.visible())
            .child(card_shape.drop_veil(
                card_background,
                swap_tint.opacity(SWAP_OVERLAY_FILL_ALPHA),
                swap_tint.opacity(SWAP_OVERLAY_BORDER_ALPHA),
            ))
            .on_drop(cx.listener(|this, drag: &SurfaceDrag, _, cx| {
                cx.emit(PaneEvent::DropSurfaceMove {
                    source_pane_id: drag.pane_id,
                    surface_id: drag.surface_id,
                    edge: this.drag_split_direction.take(),
                });
                cx.notify();
            }));
        let overlay = div()
            .absolute()
            .child(session_veil)
            .child(move_veil)
            .with_animation(
                overlay_anim_id,
                Animation::new(Duration::from_millis(130)).with_easing(ease_out_quint()),
                move |overlay, delta| {
                    let lerp = |a: f32, b: f32| a + (b - a) * delta;
                    let raw = (
                        lerp(from_rect.0, to_rect.0),
                        lerp(from_rect.1, to_rect.1),
                        lerp(from_rect.2, to_rect.2),
                        lerp(from_rect.3, to_rect.3),
                    );
                    let m = OVERLAY_MARGIN;
                    let cur = (
                        raw.0 + m,
                        raw.1 + m,
                        (raw.2 - 2.0 * m).max(0.0),
                        (raw.3 - 2.0 * m).max(0.0),
                    );
                    live_rect.set(raw);
                    overlay
                        .left(px(cur.0))
                        .top(px(cur.1))
                        .w(px(cur.2))
                        .h(px(cur.3))
                },
            );

        let content = div()
            .id("pane-content")
            .group(group_name)
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .on_drag_move::<SessionDrag>(cx.listener(
                |this, e: &DragMoveEvent<SessionDrag>, _window, cx| {
                    this.apply_drag_edge(e.bounds, e.event.position, cx);
                },
            ))
            .on_drag_move::<SurfaceDrag>(cx.listener(
                |this, e: &DragMoveEvent<SurfaceDrag>, _, cx| {
                    this.apply_drag_edge(e.bounds, e.event.position, cx);
                },
            ))
            .when(!self.is_detached(), |root| {
                root.children(self.render_tab_bar(Some(card_background), cx))
            })
            .child(div().flex_1().min_h_0().w_full().child(body))
            .children(dim_layer)
            .child(overlay);

        let has_attention = self.attention;
        let attention_color = pane_colors().conflict_color;
        self.sync_shimmer_clock(cx);
        let border_color = if has_attention {
            attention_color.opacity(0.7)
        } else if self.split_focus == SplitFocus::Focused && !self.zoomed {
            pane_colors().text_color.opacity(FOCUSED_PANE_BORDER_ALPHA)
        } else {
            pane_colors().divider_color
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(card_shape.background(card_background, Some(border_color)))
            .child(content)
            .child(card_shape.border(card_background, border_color, has_attention))
    }
}

fn header_hover_animates(epoch: u64, distance: f32, reduce_motion: bool) -> bool {
    epoch != 0 && distance > f32::EPSILON && !reduce_motion
}

fn pane_status_label(errored: bool, attention: bool) -> Option<&'static str> {
    if errored {
        Some("Agent error")
    } else if attention {
        Some("Agent needs attention")
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChipTone {
    Quiet,
    Working,
    Error,
}

fn header_chip(terminal: &crate::terminal::TerminalState) -> Option<(ChipTone, SharedString)> {
    chip_for(
        terminal.declared_status.as_ref(),
        terminal.progress,
        terminal.program_status_reported,
    )
}

fn chip_for(
    declared: Option<&paneflow_host::program_status::DeclaredStatus>,
    progress: Option<crate::terminal::types::ProgressReport>,
    program_status_reported: bool,
) -> Option<(ChipTone, SharedString)> {
    use crate::app::declared_status::{DeclaredChip, DeclaredState, declared_chip};

    match declared_chip(declared) {
        DeclaredChip::Show { label, error } => {
            let tone = if error {
                ChipTone::Error
            } else if declared.and_then(DeclaredState::of) == Some(DeclaredState::Working) {
                ChipTone::Working
            } else {
                ChipTone::Quiet
            };
            Some((tone, label))
        }
        DeclaredChip::Hidden => None,
        DeclaredChip::Fallback if program_status_reported => None,
        DeclaredChip::Fallback => progress.and_then(|report| {
            progress_chip_label(report).map(|label| (progress_chip_tone(report.state), label))
        }),
    }
}

fn progress_chip_tone(state: crate::terminal::types::ProgressState) -> ChipTone {
    use crate::terminal::types::ProgressState;

    match state {
        ProgressState::Error => ChipTone::Error,
        ProgressState::Set | ProgressState::Indeterminate => ChipTone::Working,
        ProgressState::Pause | ProgressState::Remove => ChipTone::Quiet,
    }
}

fn progress_chip_label(report: crate::terminal::types::ProgressReport) -> Option<SharedString> {
    use crate::terminal::types::ProgressState;

    match report.state {
        ProgressState::Set | ProgressState::Error => Some(match report.percent {
            Some(percent) => SharedString::from(format!("{percent}%")),
            None if matches!(report.state, ProgressState::Error) => {
                SharedString::new_static("error")
            }
            None => SharedString::new_static("working"),
        }),
        ProgressState::Indeterminate => Some(SharedString::new_static("working")),
        ProgressState::Pause => Some(SharedString::new_static("paused")),
        ProgressState::Remove => None,
    }
}

fn search_hits_label(count: usize) -> String {
    crate::app::plural(count, "hit", "hits")
}

fn new_tab_menu_item(
    pane_id: u64,
    index: usize,
    preset: &crate::app::pane_palette::Preset,
) -> MenuItem<crate::app::pane_palette::Preset> {
    let item = MenuItem::new(preset.label.clone(), preset.clone())
        .id(format!("pane-{pane_id}-new-tab-{index}"))
        .icon(preset.icon_path());
    if preset.ensure_launchable().is_ok() {
        item
    } else {
        item.detail("not installed")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TabBarFit {
    pub(crate) actions: bool,
    pub(crate) new_tab: bool,
    pub(crate) label: bool,
}

pub(crate) fn fit_tab_bar(room: f32, new_tab_width: f32, actions_width: f32) -> TabBarFit {
    let labelled = UNIFIED_TAB_MIN_WIDTH;
    TabBarFit {
        actions: room >= labelled + new_tab_width + actions_width,
        new_tab: room >= labelled + new_tab_width,
        label: room >= labelled,
    }
}

pub(crate) fn keep_active_tab_in_view(
    scroll: gpui::ScrollHandle,
    active: usize,
    width: Rc<Cell<f32>>,
) -> AnyElement {
    gpui::canvas(
        move |bounds, window, _| {
            let measured = f32::from(bounds.size.width);
            if width.replace(measured) != measured {
                scroll.scroll_to_item(active);
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn right_edge_probe(right: Rc<Cell<f32>>) -> impl IntoElement {
    gpui::canvas(
        move |bounds, window, _| {
            let measured = f32::from(bounds.right());
            if right.replace(measured) != measured {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

fn width_probe(width: Rc<Cell<f32>>) -> impl IntoElement {
    gpui::canvas(
        move |bounds, window, _| {
            let measured = f32::from(bounds.size.width);
            if width.replace(measured) != measured {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use crate::terminal::types::{ProgressReport, ProgressState};

    use gpui::{AppContext, Entity, TestAppContext};

    use super::{
        ChipTone, MAX_SURFACE_TITLE_LEN, Pane, PaneEvent, PaneSurface, badge_geometry,
        card_paints_quads, header_hover_animates, pane_card_background, pane_status_label,
        progress_chip_label, progress_chip_tone, search_hits_label, tab_badge,
        truncate_surface_title,
    };
    use crate::agent_launcher::TerminalAgent;
    use crate::terminal::TerminalView;
    use crate::ui_primitives::squircle::{squircle_builds, squircle_builds_since};

    struct BadgeStrip {
        tabs: usize,
        inset: gpui::Pixels,
        light: bool,
    }

    impl gpui::Render for BadgeStrip {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement, Styled};
            gpui::div()
                .flex()
                .pl(self.inset)
                .children((0..self.tabs).map(|tab| {
                    super::sized_badge(
                        match tab % 3 {
                            0 => Some(TerminalAgent::Pi),
                            1 => Some(TerminalAgent::Openclaw),
                            _ => Some(TerminalAgent::MuseCode),
                        },
                        self.light,
                        gpui::size(
                            gpui::px(super::TAB_BADGE_WIDTH),
                            gpui::px(super::TAB_BADGE_HEIGHT),
                        ),
                    )
                }))
        }
    }

    struct IconBadgeStrip;

    impl gpui::Render for IconBadgeStrip {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement, Styled};
            gpui::div().flex().children(
                [
                    None,
                    Some(TerminalAgent::ClaudeCode),
                    Some(TerminalAgent::Antigravity),
                    Some(TerminalAgent::Grok),
                    Some(TerminalAgent::Fx),
                ]
                .into_iter()
                .map(tab_badge),
            )
        }
    }

    #[gpui::test]
    fn shell_and_icon_set_tab_badges_draw_their_tile_and_paint_no_shape(cx: &mut TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_, _| IconBadgeStrip);
        cx.simulate_resize(gpui::size(gpui::px(300.), gpui::px(80.)));
        assert_eq!(draw_badge_frame(cx), Vec::new());
    }

    const BADGE_CONTOURS: usize = 6;

    struct CardFill {
        border: Option<gpui::Hsla>,
    }

    impl gpui::Render for CardFill {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement, Styled};
            gpui::div().size_full().relative().child(
                super::CardShape::Squircle(gpui::px(12.)).background(gpui::white(), self.border),
            )
        }
    }

    #[gpui::test]
    fn a_card_fill_stops_under_an_opaque_border_and_stays_whole_otherwise(cx: &mut TestAppContext) {
        let window = gpui::size(gpui::px(200.), gpui::px(120.));
        let bounds = gpui::Bounds::new(gpui::point(gpui::px(0.), gpui::px(0.)), window);
        for (border, depth) in [
            (Some(gpui::black()), gpui::px(0.5)),
            (Some(gpui::black().opacity(0.3)), gpui::px(0.)),
            (None, gpui::px(0.)),
        ] {
            let (_view, cx) = cx.add_window_view(|_, _| CardFill { border });
            cx.simulate_resize(window);
            assert_eq!(
                draw_badge_frame(cx),
                vec![bounds.inset(depth)],
                "border {border:?}"
            );
        }
    }

    fn draw_badge_frame(cx: &mut gpui::VisualTestContext) -> Vec<gpui::Bounds<gpui::Pixels>> {
        let start = squircle_builds();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        squircle_builds_since(start)
    }

    #[gpui::test]
    fn twelve_tab_badges_build_one_path_per_painted_shape_on_every_frame(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| BadgeStrip {
            tabs: 12,
            inset: gpui::px(0.),
            light: true,
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(80.)));
        let first = draw_badge_frame(cx);
        assert_eq!(
            first.len(),
            12 * BADGE_CONTOURS,
            "the light frame, the ring, the body, the two contours of the highlight band and the rim, once per badge"
        );
        view.update(cx, |_, cx| cx.notify());
        let second = draw_badge_frame(cx);
        assert_eq!(second, first, "every frame builds the same shapes again");
        view.update(cx, |strip, cx| {
            strip.light = false;
            cx.notify();
        });
        assert_eq!(
            draw_badge_frame(cx).len(),
            12 * (BADGE_CONTOURS - 1),
            "a dark theme draws no light frame"
        );
    }

    #[gpui::test]
    fn a_badge_strip_that_moves_builds_its_shapes_at_the_new_origin(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| BadgeStrip {
            tabs: 12,
            inset: gpui::px(0.),
            light: true,
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(80.)));
        let before = draw_badge_frame(cx);
        let shift = gpui::px(40.);
        view.update(cx, |strip, cx| {
            strip.inset = shift;
            cx.notify();
        });
        let after = draw_badge_frame(cx);
        assert_eq!(after.len(), before.len());
        for (moved, held) in after.iter().zip(&before) {
            assert_eq!(moved.size, held.size);
            assert_eq!(moved.origin, held.origin + gpui::point(shift, gpui::px(0.)));
        }
    }

    fn expected_badge_contours(
        body: gpui::Bounds<gpui::Pixels>,
        scale: f32,
    ) -> Vec<gpui::Bounds<gpui::Pixels>> {
        let layers = badge_geometry(body, scale);
        vec![
            layers.frame.0,
            layers.ring.0,
            layers.body.0,
            layers.highlight.0,
            layers.highlight.1,
            layers.rim.0,
        ]
    }

    #[gpui::test]
    fn a_scale_change_rebuilds_every_badge_shape_for_the_new_scale(cx: &mut TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_, _| BadgeStrip {
            tabs: 1,
            inset: gpui::px(0.),
            light: true,
        });
        cx.simulate_resize(gpui::size(gpui::px(200.), gpui::px(80.)));
        for scale in [2., 1., 1.5] {
            cx.simulate_scale_factor_change(scale);
            let built = draw_badge_frame(cx);
            assert_eq!(built.len(), BADGE_CONTOURS);
            assert_eq!(
                built,
                expected_badge_contours(built[2], scale),
                "every contour follows the scale {scale}"
            );
        }
    }

    #[gpui::test]
    fn moving_origins_build_each_badge_where_it_paints_and_retain_nothing(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| BadgeStrip {
            tabs: 1,
            inset: gpui::px(0.),
            light: true,
        });
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(80.)));
        let origin = draw_badge_frame(cx)[2].origin;
        for step in 1..=64 {
            let inset = gpui::px((step * 15) as f32);
            view.update(cx, |strip, cx| {
                strip.inset = inset;
                cx.notify();
            });
            let built = draw_badge_frame(cx);
            assert_eq!(built.len(), BADGE_CONTOURS, "frame {step}");
            assert_eq!(built[2].origin, origin + gpui::point(inset, gpui::px(0.)));
        }
    }

    fn device_gap(
        outer: gpui::Bounds<gpui::Pixels>,
        inner: gpui::Bounds<gpui::Pixels>,
        scale: f32,
    ) -> f32 {
        [
            inner.left() - outer.left(),
            outer.right() - inner.right(),
            inner.top() - outer.top(),
            outer.bottom() - inner.bottom(),
        ]
        .into_iter()
        .map(|gap| f32::from(gap) * scale)
        .fold(f32::INFINITY, f32::min)
    }

    #[test]
    fn every_badge_layer_clears_the_contours_beneath_it_by_half_a_device_pixel() {
        let bounds = gpui::Bounds::new(
            gpui::point(gpui::px(40.), gpui::px(7.)),
            gpui::size(gpui::px(22.), gpui::px(18.)),
        );
        for scale in [1., 1.25, 1.5, 2., 3.] {
            let layers = badge_geometry(bounds, scale);
            let (ring, body, rim) = (layers.ring.0, layers.body.0, layers.rim.0);
            let (outer, inner, _) = layers.highlight;
            let clear = |gap: f32| gap >= 0.5 - 1e-4;
            assert!(
                clear(device_gap(layers.frame.0, ring, scale)),
                "light frame spaced outside the ring at {scale}"
            );
            assert!(
                clear(device_gap(ring, body, scale)),
                "body inside the ring at {scale}"
            );
            assert!(
                clear(device_gap(body, rim, scale)),
                "rim inside the body at {scale}"
            );
            assert!(
                clear(device_gap(rim, outer, scale)),
                "highlight inside the rim edge at {scale}"
            );
            let rim_inner_top = f32::from(rim.top() + gpui::px(1.));
            let highlight_inner_top = f32::from(inner.top());
            assert!(
                clear((highlight_inner_top - rim_inner_top) * scale),
                "the highlight band ends below the rim's inner edge at {scale}"
            );
            let near =
                |a: gpui::Pixels, b: gpui::Pixels| (f32::from(a) - f32::from(b)).abs() < 1e-4;
            assert!(
                near(inner.top() - outer.top(), gpui::px(1.)),
                "the highlight band stays 1 px thick"
            );
            assert!(near(inner.bottom(), outer.bottom()));
            assert!(near(inner.left(), outer.left()) && near(inner.right(), outer.right()));
        }
    }

    #[test]
    fn pane_states_carry_a_text_label_and_not_only_a_color() {
        assert_eq!(pane_status_label(true, false), Some("Agent error"));
        assert_eq!(pane_status_label(true, true), Some("Agent error"));
        assert_eq!(
            pane_status_label(false, true),
            Some("Agent needs attention")
        );
        assert_eq!(pane_status_label(false, false), None);
    }

    #[test]
    fn the_header_hover_does_not_animate_under_reduce_motion() {
        assert!(header_hover_animates(1, 0.5, false));
        assert!(!header_hover_animates(1, 0.5, true));
        assert!(!header_hover_animates(0, 0.5, false));
        assert!(!header_hover_animates(1, 0.0, false));
    }

    fn terminal_surface(cx: &mut impl AppContext) -> PaneSurface {
        PaneSurface::Terminal(cx.new(|cx| TerminalView::display_only_for_test(1, cx)))
    }

    fn tabbed_pane(count: usize, cx: &mut impl AppContext) -> Entity<Pane> {
        let surfaces: Vec<PaneSurface> = (0..count).map(|_| terminal_surface(cx)).collect();
        cx.new(|cx| Pane::new_with_surfaces(surfaces, 0, 1, cx))
    }

    fn tab_state(pane: &Entity<Pane>, cx: &mut gpui::VisualTestContext) -> (usize, usize) {
        cx.update(|_, cx| {
            let pane = pane.read(cx);
            (pane.surfaces().len(), pane.active_surface_idx())
        })
    }

    #[gpui::test]
    fn a_projected_tab_list_replaces_the_tabs_and_activates_the_given_one(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let pane = tabbed_pane(1, cx);
        let first = cx.update(|_, cx| pane.read(cx).surfaces()[0].clone());
        let extra = cx.update(|_, cx| terminal_surface(cx));
        let extra_id = extra.entity_id();
        pane.update(cx, |pane, cx| {
            pane.project_surfaces(vec![first, extra.clone()], 1, cx)
        });
        assert_eq!(tab_state(&pane, cx), (2, 1));

        pane.update(cx, |pane, cx| pane.activate_surface(0, cx));
        assert_eq!(tab_state(&pane, cx), (2, 0));

        pane.update(cx, |pane, cx| pane.project_surfaces(vec![extra], 5, cx));
        assert_eq!(
            tab_state(&pane, cx),
            (1, 0),
            "an out-of-range index is clamped"
        );
        assert_eq!(
            cx.update(|_, cx| pane.read(cx).surfaces()[0].entity_id()),
            extra_id
        );

        pane.update(cx, |pane, cx| pane.project_surfaces(Vec::new(), 0, cx));
        assert_eq!(
            tab_state(&pane, cx),
            (1, 0),
            "an empty projection keeps the tabs"
        );
    }

    #[gpui::test]
    fn closing_a_tab_asks_the_owner_before_anything_is_removed(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let pane = tabbed_pane(2, cx);
        let asked = std::rc::Rc::new(std::cell::Cell::new(false));
        let asked_for_sub = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::CloseSurfaceRequested(_)) {
                    asked_for_sub.set(true);
                }
            })
            .detach();
        });

        pane.update(cx, |pane, cx| pane.close_surface(0, cx));
        assert!(asked.get(), "closing a tab is a request, not a removal");
        assert_eq!(tab_state(&pane, cx), (2, 0), "nothing was removed yet");
    }

    #[gpui::test]
    fn dropping_a_tab_before_the_active_one_keeps_the_active_terminal_and_reports_once(
        cx: &mut TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let pane = tabbed_pane(3, cx);
        pane.update(cx, |pane, cx| pane.activate_surface(2, cx));
        let active_before =
            cx.update(|_, cx| pane.read(cx).surface().as_terminal().map(Entity::entity_id));
        let changes = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let changes_for_sub = changes.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::SurfacesChanged) {
                    changes_for_sub.set(changes_for_sub.get() + 1);
                }
            })
            .detach();
        });

        let kept = cx.update(|_, cx| pane.read(cx).surfaces()[1..].to_vec());
        pane.update(cx, |pane, cx| pane.project_surfaces(kept.clone(), 1, cx));
        assert_eq!(tab_state(&pane, cx), (2, 1));
        let active_after =
            cx.update(|_, cx| pane.read(cx).surface().as_terminal().map(Entity::entity_id));
        assert_eq!(active_after, active_before);
        assert_eq!(changes.get(), 1);

        pane.update(cx, |pane, cx| pane.project_surfaces(kept, 1, cx));
        assert_eq!(changes.get(), 1, "the same projection changes nothing");
    }

    #[gpui::test]
    fn closing_the_last_tab_asks_to_remove_the_pane(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let pane = tabbed_pane(1, cx);
        let requested = std::rc::Rc::new(std::cell::Cell::new(false));
        let requested_for_sub = requested.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &PaneEvent, _| {
                if matches!(event, PaneEvent::CloseRequested) {
                    requested_for_sub.set(true);
                }
            })
            .detach();
        });

        pane.update(cx, |pane, cx| pane.close_surface(0, cx));
        assert!(
            requested.get(),
            "closing the last tab asks the owner to close the pane"
        );
        assert_eq!(tab_state(&pane, cx), (1, 0));
    }

    #[gpui::test]
    fn a_natural_exit_keeps_the_surface_as_a_passive_final_view(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        for count in [1usize, 2] {
            let pane = tabbed_pane(count, cx);
            let terminal = cx.update(|_, cx| {
                pane.read(cx).surfaces()[0]
                    .as_terminal()
                    .expect("a terminal surface")
                    .clone()
            });
            let events = std::rc::Rc::new(std::cell::Cell::new(0usize));
            let events_for_sub = events.clone();
            cx.update(|_, cx| {
                cx.subscribe(&pane, move |_, _: &PaneEvent, _| {
                    events_for_sub.set(events_for_sub.get() + 1);
                })
                .detach();
            });

            terminal.update(cx, |_, cx| {
                cx.emit(crate::terminal::TerminalEvent::ChildExited)
            });

            assert_eq!(
                events.get(),
                0,
                "US-009: a natural exit never asks the owner to stop or remove anything"
            );
            assert_eq!(tab_state(&pane, cx), (count, 0));
            cx.update(|_, cx| {
                assert!(
                    pane.read(cx).contains_terminal(&terminal),
                    "US-009: the exited terminal stays in place as a final view"
                );
            });
        }
    }

    #[gpui::test]
    fn moving_a_surface_keeps_the_terminal_and_its_final_view_in_the_destination(
        cx: &mut TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let source = tabbed_pane(2, cx);
        let target = tabbed_pane(1, cx);
        let surface = cx.update(|_, cx| source.read(cx).surfaces()[0].clone());
        let terminal = surface.as_terminal().unwrap().clone();
        let mut destination = cx.update(|_, cx| target.read(cx).surfaces().to_vec());
        destination.push(surface);
        target.update(cx, |pane, cx| pane.project_surfaces(destination, 1, cx));
        let remaining = cx.update(|_, cx| source.read(cx).surfaces()[1..].to_vec());
        source.update(cx, |pane, cx| pane.project_surfaces(remaining, 0, cx));
        cx.update(|_, cx| {
            assert!(!source.read(cx).contains_terminal(&terminal));
            assert_eq!(target.read(cx).active_terminal_opt(), Some(&terminal));
        });
        terminal.update(cx, |_, cx| {
            cx.emit(crate::terminal::TerminalEvent::ChildExited)
        });
        assert_eq!(tab_state(&source, cx), (1, 0));
        assert_eq!(tab_state(&target, cx), (2, 1));
        cx.update(|_, cx| {
            assert_eq!(target.read(cx).active_terminal_opt(), Some(&terminal));
        });
    }

    #[test]
    fn search_hits_label_names_a_single_hit_in_the_singular() {
        assert_eq!(search_hits_label(1), "1 hit");
        assert_eq!(search_hits_label(2), "2 hits");
        assert_eq!(search_hits_label(12), "12 hits");
    }

    #[test]
    fn osc_9_4_shows_until_an_osc_7501_report_latches_it() {
        use crate::terminal::types::{ProgressReport, ProgressState};

        let forty = Some(ProgressReport {
            state: ProgressState::Set,
            percent: Some(40),
        });

        let never_reported = super::chip_for(None, forty, false);
        assert_eq!(
            never_reported
                .map(|(_, label)| label.to_string())
                .as_deref(),
            Some("40%")
        );

        assert_eq!(
            super::chip_for(None, forty, true),
            None,
            "a report and a clearing prompt latch it"
        );
    }

    #[test]
    fn progress_chip_label_prefers_the_percentage_and_names_every_other_state() {
        let label = |state, percent| progress_chip_label(ProgressReport { state, percent });

        assert_eq!(label(ProgressState::Set, Some(42)).as_deref(), Some("42%"));
        assert_eq!(
            label(ProgressState::Error, Some(80)).as_deref(),
            Some("80%")
        );
        assert_eq!(label(ProgressState::Set, None).as_deref(), Some("working"));
        assert_eq!(label(ProgressState::Error, None).as_deref(), Some("error"));
        assert_eq!(
            label(ProgressState::Indeterminate, Some(10)).as_deref(),
            Some("working")
        );
        assert_eq!(
            label(ProgressState::Pause, Some(10)).as_deref(),
            Some("paused")
        );
        assert_eq!(label(ProgressState::Remove, None), None);
    }

    fn blended(
        blur: crate::window_chrome::veil::BlurSupport,
    ) -> crate::window_chrome::veil::Backdrop {
        crate::window_chrome::veil::Backdrop::new(
            paneflow_config::schema::BackgroundStyle::Blended,
            true,
            blur,
        )
    }

    #[test]
    fn the_backdrop_reaches_only_terminal_cards() {
        use crate::window_chrome::veil::{Backdrop, BlurSupport};
        let theme = crate::theme::default_dark();

        for backdrop in [
            Backdrop::THEMED,
            blended(BlurSupport::Full),
            blended(BlurSupport::None),
        ] {
            assert_eq!(
                pane_card_background(&theme, backdrop, false),
                theme.background
            );
        }
        assert_eq!(
            pane_card_background(&theme, Backdrop::THEMED, true),
            theme.background
        );
    }

    #[test]
    fn a_blurred_terminal_card_shades_toward_the_theme() {
        use crate::window_chrome::veil::BlurSupport;
        let dark = crate::theme::default_dark();
        let light = crate::theme::default_light();

        assert_eq!(
            pane_card_background(&dark, blended(BlurSupport::Full), true),
            gpui::black().opacity(0.35)
        );
        assert_eq!(
            pane_card_background(&light, blended(BlurSupport::Full), true),
            gpui::white().opacity(0.35)
        );
    }

    #[test]
    fn an_unblurred_terminal_card_is_opaque() {
        use crate::window_chrome::veil::BlurSupport;
        for theme in [crate::theme::default_dark(), crate::theme::default_light()] {
            assert_eq!(
                pane_card_background(&theme, blended(BlurSupport::None), true),
                theme.background
            );
        }
    }

    #[test]
    fn every_agent_and_the_shell_wear_an_embedded_round_badge() {
        use crate::ui_primitives::interface_style::{Shape, scoped};
        scoped(Shape::Rounded, || {
            let agents = crate::agent_launcher::TerminalAgent::all()
                .map(Some)
                .chain([None]);
            for agent in agents {
                for light in [true, false] {
                    let round = super::round_tab_badge(agent, light)
                        .unwrap_or_else(|| panic!("{agent:?} has no round badge"));
                    let asset = crate::assets::Assets::get(round)
                        .unwrap_or_else(|| panic!("`{round}` is not embedded"));
                    assert!(asset.data.starts_with(b"<svg"), "{round}");
                }
            }
        });
    }

    #[test]
    fn a_comfortable_pane_card_rounds_its_corners_at_eight_pixels() {
        let shape = super::CardShape::from(crate::layout::CardFrame::Card);
        assert!(
            matches!(shape, super::CardShape::Squircle(radius) if radius == gpui::px(8.)),
            "a pane card keeps a tight corner"
        );
        let morph = crate::layout::morph_corners(gpui::Edges::default(), 1.0);
        assert_eq!(morph, gpui::Corners::all(gpui::px(8.)));
    }

    #[test]
    fn the_drop_veil_nests_concentrically_inside_a_comfortable_card() {
        let card = super::CardShape::Squircle(crate::app::constants::PANE_CARD_RADIUS);
        assert_eq!(
            card.drop_veil_radius() + gpui::px(super::OVERLAY_MARGIN),
            crate::app::constants::PANE_CARD_RADIUS
        );
        assert_eq!(
            super::CardShape::Squircle(gpui::px(10.)).drop_veil_radius(),
            gpui::px(super::OVERLAY_RADIUS)
        );
        assert_eq!(
            super::CardShape::Flush(gpui::Edges::default()).drop_veil_radius(),
            gpui::px(super::OVERLAY_RADIUS)
        );
    }

    #[test]
    fn a_compact_tab_nests_concentrically_in_the_pane_corner() {
        let radius = super::CardShape::Flush(gpui::Edges::default())
            .tab_chip_radius()
            .unwrap();
        assert_eq!(
            radius + gpui::px(super::ROUNDED_TAB_VERTICAL_INSET),
            crate::app::constants::PANEL_CORNER_RADIUS
        );
        assert_eq!(
            super::CardShape::Squircle(crate::app::constants::PANE_CARD_RADIUS).tab_chip_radius(),
            None
        );
    }

    #[test]
    fn a_classic_tab_rounds_concentrically_around_its_card_badge_whatever_the_frame() {
        use crate::ui_primitives::interface_style::{Shape, scoped};
        scoped(Shape::Classic, || {
            for shape in [
                super::CardShape::Flush(gpui::Edges::default()),
                super::CardShape::Squircle(crate::app::constants::PANE_CARD_RADIUS),
                super::CardShape::Morph {
                    radii: gpui::Corners::default(),
                    comfort: 0.5,
                },
            ] {
                assert_eq!(
                    shape.tab_chip_radius(),
                    Some(gpui::px(
                        super::TAB_BADGE_RADIUS
                            + super::CLASSIC_TAB_BADGE_INSET
                            + super::UNIFIED_TAB_BORDER_WIDTH
                    ))
                );
                assert_eq!(
                    super::unified_tab_height(),
                    super::TAB_BADGE_HEIGHT
                        + 2. * (super::CLASSIC_TAB_BADGE_INSET + super::UNIFIED_TAB_BORDER_WIDTH)
                );
            }
        });
    }

    #[test]
    fn only_active_progress_shimmers() {
        assert_eq!(progress_chip_tone(ProgressState::Set), ChipTone::Working);
        assert_eq!(
            progress_chip_tone(ProgressState::Indeterminate),
            ChipTone::Working
        );
        assert_eq!(progress_chip_tone(ProgressState::Pause), ChipTone::Quiet);
        assert_eq!(progress_chip_tone(ProgressState::Error), ChipTone::Error);
    }

    #[test]
    fn a_translucent_linux_card_strokes_its_border_on_the_fill_geometry() {
        let theme = crate::theme::default_dark();

        assert!(!card_paints_quads(theme.background));
        #[cfg(target_os = "linux")]
        assert!(card_paints_quads(pane_card_background(
            &theme,
            blended(crate::window_chrome::veil::BlurSupport::Full),
            true
        )));
    }

    #[test]
    fn short_titles_pass_through_unchanged() {
        assert_eq!(truncate_surface_title("README.md"), "README.md");
        assert_eq!(truncate_surface_title("Terminal"), "Terminal");
    }

    #[test]
    fn exactly_max_chars_is_not_truncated() {
        let s: String = "x".repeat(MAX_SURFACE_TITLE_LEN);
        assert_eq!(truncate_surface_title(&s), s);
    }

    #[test]
    fn over_max_gets_ellipsis() {
        let input = "prd-opencode-sessions.mdX";
        let out = truncate_surface_title(input);
        assert_eq!(out.chars().count(), MAX_SURFACE_TITLE_LEN);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn multibyte_utf8_does_not_panic() {
        let input = "événement-très-très-long-fichier.md";
        let out = truncate_surface_title(input);
        assert_eq!(out.chars().count(), MAX_SURFACE_TITLE_LEN);
        assert!(out.ends_with('…'));
        let cjk = "プロジェクト・パネフロー・テスト・ドキュメント.md";
        let out = truncate_surface_title(cjk);
        assert_eq!(out.chars().count(), MAX_SURFACE_TITLE_LEN);
    }

    #[gpui::test]
    fn the_header_dims_only_the_directory_of_the_pane_text(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let cx = cx.add_empty_window();
        let terminal = cx.new(|cx| crate::terminal::TerminalView::display_only_for_test(1, cx));
        let cwd = {
            let mut path = std::path::PathBuf::from(crate::pane_text::home_text().expect("home"));
            path.extend(["dev", "x"]);
            path.to_string_lossy().into_owned()
        };
        terminal.update(cx, |view, _| {
            view.terminal.reported_cwd = Some(cwd);
            view.terminal.pane_facts.foreground =
                Some(paneflow_host::pane_facts::ForegroundProcess {
                    pid: 7,
                    name: "htop".to_string(),
                    argv0: None,
                    cwd: None,
                });
        });
        let text = cx.update(|_, cx| super::Pane::terminal_pane_text(&terminal, cx));
        let separator = std::path::MAIN_SEPARATOR;
        assert_eq!(text.text, format!("htop ~{separator}dev{separator}x"));
        assert!(!text.text.contains("System Monitor"));
        assert_eq!(
            super::dimmed_directory_range(&text.text, text.directory_start),
            Some(5..text.text.len()),
            "the program name keeps the label color, the directory alone is muted"
        );

        terminal.update(cx, |view, _| {
            view.terminal.program_title = Some("Exploration".to_string());
        });
        let titled = cx.update(|_, cx| super::Pane::terminal_pane_text(&terminal, cx));
        assert_eq!(titled.text, "Exploration");
        assert_eq!(
            super::dimmed_directory_range(&titled.text, titled.directory_start),
            None,
            "an agent's title is drawn whole in the label color"
        );
    }

    #[test]
    fn a_truncated_header_keeps_its_dimmed_directory_inside_the_label() {
        let long = format!("node {}", "~/a".repeat(40));
        let label = truncate_surface_title(&long);
        assert!(label.ends_with('\u{2026}'));
        assert_eq!(
            super::dimmed_directory_range(&label, Some(5)),
            Some(5..label.len())
        );
        assert_eq!(super::dimmed_directory_range("node", Some(5)), None);
    }

    #[test]
    fn a_tab_bar_with_room_shows_every_control() {
        assert_eq!(
            super::fit_tab_bar(400., 25., 120.),
            super::TabBarFit {
                actions: true,
                new_tab: true,
                label: true,
            }
        );
    }

    #[test]
    fn a_narrow_tab_bar_drops_the_actions_then_the_new_tab_button_then_the_label() {
        let labelled = super::UNIFIED_TAB_MIN_WIDTH;
        assert_eq!(
            super::fit_tab_bar(labelled + 25. + 119., 25., 120.),
            super::TabBarFit {
                actions: false,
                new_tab: true,
                label: true,
            }
        );
        assert_eq!(
            super::fit_tab_bar(labelled + 24., 25., 120.),
            super::TabBarFit {
                actions: false,
                new_tab: false,
                label: true,
            }
        );
        assert_eq!(
            super::fit_tab_bar(labelled - 1., 25., 120.),
            super::TabBarFit {
                actions: false,
                new_tab: false,
                label: false,
            }
        );
    }

    #[test]
    fn the_pane_tabs_are_a_tab_list_whose_tabs_select_and_close_by_name() {
        use crate::ui_primitives::AccessibleControlExt as _;
        use gpui::accesskit::{Action, Node, Role};
        use gpui::{InteractiveElement as _, div};
        fn exposed<E: gpui::Element>(element: &E) -> (Role, Node) {
            let role = gpui::Element::a11y_role(element).expect("a role");
            let mut node = Node::new(role);
            gpui::Element::write_a11y_info(element, &mut node);
            (role, node)
        }
        let (role, node) = exposed(&super::tab_list(
            div().id("pane-tab-strip"),
            super::PANE_TABS_LABEL,
        ));
        assert_eq!(role, Role::TabList);
        assert_eq!(node.label(), Some(super::PANE_TABS_LABEL));
        let titles = ["~/dev/paneflow", "Claude Code", "cargo test"];
        for (index, title) in titles.into_iter().enumerate() {
            let selected = index == 1;
            let place = super::TabPlace {
                index,
                count: titles.len(),
                selected,
            };
            let chip = super::expose_tab(
                super::unified_tab_chip("chip".into(), "group".into(), selected, true, None),
                title,
                place,
            )
            .on_activate(|_, _, _| {});
            let (role, node) = exposed(&chip);
            assert_eq!(role, Role::Tab, "{title}");
            assert_eq!(node.label(), Some(title));
            assert_eq!(node.is_selected(), Some(selected), "{title}");
            assert_eq!(node.position_in_set(), Some(index + 1), "{title}");
            assert_eq!(node.size_of_set(), Some(titles.len()), "{title}");
            assert!(node.supports_action(Action::Click), "{title}");
            let close =
                super::tab_close_button("close".into(), false, title).on_activate(|_, _, _| {});
            let (role, node) = exposed(&close);
            assert_eq!(role, Role::Button, "{title}");
            assert_eq!(node.label(), Some(format!("Close {title}").as_str()));
            assert!(node.supports_action(Action::Click), "{title}");
        }
    }

    #[test]
    fn a_rounded_active_pane_tab_drops_its_fill_and_turns_its_text_white() {
        use crate::ui_primitives::interface_style::{Shape, scoped};
        use gpui::Styled as _;
        let text: gpui::Hsla = gpui::rgb(0x00d4_d4d4).into();
        let active_chip_fill = || {
            super::unified_tab_chip(
                "chip".into(),
                "group".into(),
                true,
                super::pane_tab_fills_active(),
                None,
            )
            .style()
            .background
            .is_some()
        };
        scoped(Shape::Rounded, || {
            assert!(!active_chip_fill());
            assert_eq!(super::active_pane_tab_text(text, false), gpui::white());
            assert_eq!(super::active_pane_tab_text(text, true), text);
        });
        scoped(Shape::Classic, || {
            assert!(active_chip_fill());
            assert_eq!(super::active_pane_tab_text(text, false), text);
        });
    }

    #[test]
    fn a_rounded_pane_tab_hovers_to_the_text_color_at_eight_percent_as_rex_does() {
        use crate::ui_primitives::interface_style::{Shape, scoped};
        let channels = |color: gpui::Hsla| {
            let color = gpui::Rgba::from(color);
            [color.r, color.g, color.b, color.a]
        };
        scoped(Shape::Rounded, || {
            let text = crate::theme::active_palette().text_color;
            let wanted = gpui::Hsla { a: 0.08, ..text };
            for radius in [None, Some(gpui::px(6.))] {
                let fill = || super::rounded_tab_hover_fill("fill".into(), radius);
                let hovered = fill()
                    .background_at(1.)
                    .expect("a hovered tab paints a fill");
                for (painted, wanted) in channels(hovered).into_iter().zip(channels(wanted)) {
                    assert!(
                        (painted - wanted).abs() < 1e-4,
                        "hovered fill {hovered:?}, text_color at 0.08 {wanted:?}"
                    );
                }
                let resting = fill()
                    .background_at(0.)
                    .expect("a resting tab keeps a fill");
                assert_eq!(resting.a, 0., "a resting tab shows the bar through");
            }
        });
    }

    #[test]
    fn the_move_glyph_a_hovered_rounded_tab_shows_is_lucide_move() {
        let svg = <crate::assets::Assets as rust_embed::RustEmbed>::get(super::MOVE_GLYPH)
            .expect("the move glyph is embedded");
        let svg = String::from_utf8_lossy(&svg.data).into_owned();
        for path in [
            "M12 2v20",
            "m15 19-3 3-3-3",
            "m19 9 3 3-3 3",
            "M2 12h20",
            "m5 9-3 3 3 3",
            "m9 5 3-3 3 3",
        ] {
            assert!(svg.contains(path), "move.svg lacks {path}");
        }
    }

    #[test]
    fn the_pane_plus_is_a_named_button_that_reports_its_menu() {
        use crate::ui_primitives::AccessibleControlExt as _;
        use gpui::accesskit::{Action, Node, Role};
        use gpui::{InteractiveElement as _, div};
        for open in [false, true] {
            let button =
                super::expose_new_tab_button(div().id("plus"), open).on_activate(|_, _, _| {});
            let role = gpui::Element::a11y_role(&button).expect("a role");
            let mut node = Node::new(role);
            gpui::Element::write_a11y_info(&button, &mut node);
            assert_eq!(role, Role::Button);
            assert_eq!(node.label(), Some(super::NEW_PANE_TAB_LABEL));
            assert_eq!(node.is_expanded(), Some(open));
            assert!(node.supports_action(Action::Click));
        }
    }

    struct HiddenCloseHarness {
        selected: usize,
        closed: usize,
    }

    impl gpui::Render for HiddenCloseHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use crate::ui_primitives::AccessibleControlExt as _;
            use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, div, px};
            let group: gpui::SharedString = "harness-tab-group".into();
            div().size_full().p(px(40.)).child(
                super::unified_tab_chip("chip".into(), group.clone(), false, true, None)
                    .w(px(200.))
                    .on_activate(cx.listener(|this, _, _, cx| {
                        this.selected += 1;
                        cx.notify();
                    }))
                    .child(div().flex_1())
                    .child(
                        super::hide_until_hover(
                            super::tab_close_button("close".into(), false, "zsh"),
                            &group,
                        )
                        .debug_selector(|| "hidden-close".into())
                        .on_activate(cx.listener(|this, _, _, cx| {
                            this.closed += 1;
                            cx.stop_propagation();
                            cx.notify();
                        })),
                    ),
            )
        }
    }

    #[gpui::test]
    fn a_close_button_hidden_until_hover_still_answers_a_press_at_its_center(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, _| HiddenCloseHarness {
            selected: 0,
            closed: 0,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let close = cx
            .debug_bounds("hidden-close")
            .expect("the close button is laid out while hidden");
        cx.simulate_click(close.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |harness, _| (harness.selected, harness.closed)),
            (0, 1),
            "a click synthesized at the hidden close button closes the tab and does not select it"
        );
    }

    struct RevealCloseHarness;

    impl gpui::Render for RevealCloseHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, div, px};
            div()
                .size_full()
                .flex()
                .items_start()
                .p(px(40.))
                .child(super::revealing_pane_tab(
                    super::unified_tab_frame("chip".into(), "group".into(), None)
                        .debug_selector(|| "reveal-chip".into())
                        .child(div().w(px(60.)).h(px(12.))),
                    Some(Box::new(|progress| {
                        super::tab_close_button("close".into(), true, "zsh").child(
                            gpui::svg()
                                .path("icons/close.svg")
                                .size(px(12.))
                                .text_color(gpui::white())
                                .with_transformation(super::tab_close_glyph_reveal(progress)),
                        )
                    })),
                ))
        }
    }

    #[gpui::test]
    fn a_rounded_tab_keeps_no_room_for_its_close_until_the_pointer_rests_on_it(
        cx: &mut TestAppContext,
    ) {
        let (_view, cx) = cx.add_window_view(|_, _| RevealCloseHarness);
        let slot_width = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.debug_bounds(super::PANE_TAB_CLOSE_SLOT)
                .expect("the close slot is laid out")
                .size
                .width
        };
        let resting_chip = {
            assert_eq!(slot_width(cx), gpui::px(0.));
            cx.debug_bounds("reveal-chip").expect("the tab is laid out")
        };
        cx.simulate_mouse_move(resting_chip.center(), None, gpui::Modifiers::default());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while slot_width(cx) < gpui::px(super::TAB_CLOSE_SIZE + super::ROUNDED_TAB_GAP) {
            assert!(
                std::time::Instant::now() < deadline,
                "the close never opened under the pointer"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let hovered_chip = cx.debug_bounds("reveal-chip").expect("the tab is laid out");
        assert_eq!(
            hovered_chip.size.width - resting_chip.size.width,
            gpui::px(super::TAB_CLOSE_SIZE + super::ROUNDED_TAB_GAP),
            "the open close takes its own width and one gap, and none of it at rest"
        );
    }
}
