use super::*;

pub(crate) const SIDEBAR_ROW_MARGIN_X: f32 = 8.0;
pub(crate) const SIDEBAR_ROW_PADDING_LEFT: f32 = 10.0;
pub(crate) const SIDEBAR_ROW_PADDING_RIGHT: f32 = 8.0;
pub(crate) const SIDEBAR_TAB_TEXT_SIZE: f32 = 40. / 3.;
pub(crate) const SIDEBAR_ROW_PADDING_Y: f32 = 6.0;
pub(super) const SIDEBAR_ROW_GAP: f32 = 3.0;
pub(crate) const SIDEBAR_ROW_LINE_HEIGHT: f32 = 20.0;
pub(crate) const SIDEBAR_TITLE_ROW_GAP: f32 = 8.0;
pub(super) const SIDEBAR_BADGE_TITLE_GAP: f32 = 6.0;
pub(super) const SIDEBAR_HEADING_TEXT_SIZE: f32 = 12.0;
pub(crate) const SIDEBAR_COMPACT_BELOW: f32 = 120.0;
const SIDEBAR_COMPACT_ROW_MARGIN_X: f32 = 6.0;
const SIDEBAR_COMPACT_LIST_TOP: f32 = 8.0;
pub(super) const SIDEBAR_COMPACT_LIST_PADDING_TOP: f32 =
    SIDEBAR_COMPACT_LIST_TOP - SIDEBAR_ROW_SPACING;
const SIDEBAR_COMPACT_DIVIDER_HEIGHT: f32 = 13.0;
const SIDEBAR_COMPACT_DIVIDER_INSET: f32 = 6.0;
const SIDEBAR_COMPACT_ICON_SIZE: f32 = 16.0;
pub(super) const SIDEBAR_HEADING_FIRST_HEIGHT: f32 = 24.0;
pub(super) const SIDEBAR_HEADING_HEIGHT: f32 = 30.0;
pub(super) const SIDEBAR_HEADING_PADDING_LEFT: f32 = 8.0;
pub(super) const SIDEBAR_HEADING_GAP: f32 = 2.0;
pub(super) const SIDEBAR_HEADING_BUTTON_OPACITY: f32 = 0.7;
pub(super) const SIDEBAR_HEADING_BUTTON_SIZE: f32 = 22.0;
const SIDEBAR_HEADING_BUTTON_RADIUS: f32 = 4.0;
const SIDEBAR_HEADING_BUTTON_PRESS_TINT: f32 = 0.2;
pub(super) const SIDEBAR_BRANCH_GAP: f32 = 6.0;
const TITLE_LINE_SNAP_SLACK: f32 = 1.0;
pub(super) const SIDEBAR_TRAILING_MAX_SHARE: f32 = 0.5;
const SIDEBAR_ROW_MIN_HEIGHT: f32 = 32.0;
const SIDEBAR_ROW_RADIUS: gpui::Pixels = px(6.);
const SIDEBAR_SELECTED_LIFT_BELOW: f32 = 0.21;
pub(crate) const SIDEBAR_MOTION: std::time::Duration = std::time::Duration::from_millis(150);
pub(super) const SIDEBAR_DRAG_THRESHOLD: f32 = 12.0;
pub(crate) const SIDEBAR_FOLDER_SLOT_WIDTH: f32 = 20.0;
pub(super) use crate::app::constants::rail_row_radius;
pub(super) const SIDEBAR_ROW_CAPSULE_RADIUS: gpui::Pixels = px(SIDEBAR_ROW_MIN_HEIGHT / 2.);
pub(super) const SIDEBAR_HEADER_BUTTON_WIDTH: f32 = crate::app::constants::HEADER_BUTTON_WIDTH;
pub(super) const SIDEBAR_HEADER_BUTTON_HEIGHT: f32 = crate::app::constants::HEADER_BUTTON_HEIGHT;
pub(super) const SIDEBAR_LANE_GLYPH_SIZE: f32 = 11.0;
pub(super) const SIDEBAR_GLYPH_HOVER_SIZE: f32 = 20.0;
const SIDEBAR_GLYPH_HOVER_SIDE_INSET: f32 =
    (SIDEBAR_GLYPH_HOVER_SIZE - SIDEBAR_LANE_GLYPH_SIZE) / 2.;
pub(super) const SIDEBAR_GLYPH_HOVER_ROW_INSET: f32 =
    SIDEBAR_ROW_PADDING_Y + (SIDEBAR_ROW_LINE_HEIGHT - SIDEBAR_GLYPH_HOVER_SIZE) / 2.;
pub(super) const SIDEBAR_GLYPH_EDGE_SPACE: f32 =
    SIDEBAR_GLYPH_HOVER_ROW_INSET - (SIDEBAR_ROW_PADDING_RIGHT - SIDEBAR_GLYPH_HOVER_SIDE_INSET);
const GEIST_ASCENT_EM: f32 = 1.005;
const GEIST_DESCENT_EM: f32 = 0.295;
pub(crate) const GEIST_X_HEIGHT_EM: f32 = 0.532;
pub(crate) const GEIST_CAP_HEIGHT_EM: f32 = 0.710;
pub(super) const SIDEBAR_ROW_SPACING: f32 = 2.0;
pub(super) const SIDEBAR_HEADER_ICON_WIDTH: f32 = crate::app::constants::SIDEBAR_HEADER_ICON_SIZE;
pub(super) const SIDEBAR_TITLE_TOOLTIP_MIN_CHARS: usize = 13;

pub(super) fn with_tab_style<T>(
    style: Option<paneflow_config::schema::InterfaceStyle>,
    build: impl FnOnce() -> T,
) -> T {
    use crate::ui_primitives::interface_style::{scoped, shape};
    scoped(style.map_or_else(shape, Into::into), build)
}

pub(super) fn sidebar_row_radius() -> gpui::Pixels {
    use crate::ui_primitives::interface_style::{Shape, shape};
    match shape() {
        Shape::Rounded | Shape::Capsule => SIDEBAR_ROW_CAPSULE_RADIUS,
        Shape::Surface => SIDEBAR_ROW_RADIUS,
        Shape::Classic => rail_row_radius(),
    }
}

pub(super) fn sidebar_row_hover_color() -> gpui::Hsla {
    if crate::window_chrome::veil::frame_backdrop().is_blended() {
        crate::app::constants::sidebar_tab_hover_background()
    } else {
        crate::theme::active_palette().surface_hover_color
    }
}

pub(super) fn sidebar_row_fills(active: bool) -> (Option<gpui::Hsla>, Option<gpui::Hsla>) {
    let fill = sidebar_row_hover_color();
    if active {
        (Some(fill), None)
    } else {
        (None, Some(fill))
    }
}

pub(crate) fn relative_luminance(color: gpui::Hsla) -> f32 {
    let rgb = color.to_rgb();
    0.2126 * rgb.r.clamp(0., 1.).powf(2.2)
        + 0.7152 * rgb.g.clamp(0., 1.).powf(2.2)
        + 0.0722 * rgb.b.clamp(0., 1.).powf(2.2)
}

pub(super) fn sidebar_selected_fill(ui: crate::theme::ColorPalette) -> gpui::Hsla {
    let base = ui.tooltip_background_color;
    let rgb = base.to_rgb();
    let lift = |channel: f32| {
        let toward = if channel < 0.5 { 2. * channel } else { 1. };
        channel + (toward - channel) * 0.5
    };
    let rgb = if relative_luminance(base) < SIDEBAR_SELECTED_LIFT_BELOW {
        gpui::Rgba {
            r: lift(rgb.r),
            g: lift(rgb.g),
            b: lift(rgb.b),
            a: 1.,
        }
    } else {
        gpui::Rgba { a: 1., ..rgb }
    };
    rgb.into()
}

pub(super) fn sidebar_tab_radius() -> gpui::Pixels {
    crate::ui_primitives::interface_style::pick(gpui::Pixels::MAX, crate::ui_primitives::ROW_RADIUS)
}

pub(super) fn activity_tab_radius() -> gpui::Pixels {
    crate::ui_primitives::interface_style::pick(
        SIDEBAR_ROW_CAPSULE_RADIUS,
        crate::ui_primitives::ROW_RADIUS,
    )
}

pub(super) fn with_tab_contour<T>(build: impl FnOnce() -> T) -> T {
    use crate::ui_primitives::interface_style::{Shape, classic, scoped};
    scoped(
        if classic() {
            Shape::Rounded
        } else {
            Shape::Capsule
        },
        build,
    )
}

pub(in crate::app) fn sidebar_tab_surface(
    ui: crate::theme::ColorPalette,
    glass: bool,
) -> AnyElement {
    sidebar_focus_surface(ui, sidebar_tab_radius(), sidebar_selected_fill(ui), glass)
}

pub(super) fn sidebar_tab_fill(fill: gpui::Hsla) -> AnyElement {
    let radius = sidebar_tab_radius();
    with_tab_contour(|| crate::ui_primitives::squircle::squircle_fill(radius, fill))
        .into_any_element()
}

pub(super) fn sidebar_focus_surface(
    ui: crate::theme::ColorPalette,
    radius: gpui::Pixels,
    fill: gpui::Hsla,
    glass: bool,
) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(with_tab_contour(|| {
            crate::ui_primitives::squircle::squircle_fill(radius, fill)
        }))
        .when(glass, |surface| {
            surface.child(if crate::ui_primitives::interface_style::classic() {
                crate::pane_group::glass_squircle_edge(radius, ui.appearance)
            } else {
                crate::pane_group::glass_card_edge(radius, ui.appearance)
            })
        })
        .into_any_element()
}

pub(super) fn with_sidebar_row_shape<T>(build: impl FnOnce() -> T) -> T {
    use crate::ui_primitives::interface_style::{Shape, scoped, shape};
    match shape() {
        Shape::Rounded => scoped(Shape::Capsule, build),
        _ => build(),
    }
}

pub(super) fn sidebar_workspace_row_content_width(sidebar_width: f32) -> f32 {
    sidebar_width
        - SIDEBAR_ROW_MARGIN_X * 2.0
        - SIDEBAR_ROW_PADDING_LEFT
        - SIDEBAR_ROW_PADDING_RIGHT
}

pub(super) fn sidebar_title_row(
    content_width: f32,
    main: gpui::Div,
    trailing: gpui::Div,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .w(px(content_width))
        .max_w(px(content_width))
        .min_w_0()
        .child(
            main.flex_1()
                .min_w_0()
                .overflow_x_hidden()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SIDEBAR_BADGE_TITLE_GAP)),
        )
        .child(trailing)
}

pub(super) fn sidebar_row_trailing(
    revealed: impl IntoElement,
    lane_slot: Option<AnyElement>,
    reveal: f32,
) -> gpui::Div {
    let lead = if lane_slot.is_some() { 1. } else { reveal };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .pl(px(SIDEBAR_TITLE_ROW_GAP * lead))
        .child(revealed)
        .children(lane_slot)
}

pub(super) fn sidebar_tab_title(
    title: gpui::Div,
    branch: Option<AnyElement>,
    has_icon: bool,
) -> gpui::Div {
    sidebar_title_with_trailing(title, branch, SIDEBAR_BRANCH_GAP)
        .when(has_icon, |line| line.relative().top(px(-1.)))
}

pub(super) fn sidebar_title_with_trailing(
    title: impl IntoElement,
    trailing: Option<impl IntoElement>,
    gap: f32,
) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_initial()
        .min_w_0()
        .overflow_x_hidden()
        .child(TitleLine {
            title: title_line_slot(title),
            trailing: trailing.map(title_line_slot),
            gap: px(gap),
        })
}

fn title_line_slot(content: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .min_w_0()
        .max_w_full()
        .overflow_x_hidden()
        .child(content)
        .into_any_element()
}

pub(super) fn title_line_widths(
    available: gpui::Pixels,
    title: gpui::Pixels,
    trailing: Option<gpui::Pixels>,
    gap: gpui::Pixels,
) -> (gpui::Pixels, Option<gpui::Pixels>) {
    let slack = px(TITLE_LINE_SNAP_SLACK);
    let Some(trailing) = trailing else {
        let width = if available + slack >= title {
            title
        } else {
            available
        };
        return (width, None);
    };
    if available + slack >= title + gap + trailing {
        return (title, Some(trailing));
    }
    let left_by_title = available - gap - title;
    let trailing_width = trailing
        .min((available * SIDEBAR_TRAILING_MAX_SHARE).max(left_by_title))
        .max(px(0.));
    let title_width = title.min(available - gap - trailing_width).max(px(0.));
    (title_width, Some(trailing_width))
}

struct TitleLine {
    title: AnyElement,
    trailing: Option<AnyElement>,
    gap: gpui::Pixels,
}

struct TitleLineNaturalSizes {
    title: gpui::Size<gpui::Pixels>,
    trailing: Option<gpui::Size<gpui::Pixels>>,
}

fn title_line_space(width: gpui::AvailableSpace) -> gpui::Size<gpui::AvailableSpace> {
    gpui::size(width, gpui::AvailableSpace::MinContent)
}

impl gpui::Element for TitleLine {
    type RequestLayoutState = TitleLineNaturalSizes;
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, TitleLineNaturalSizes) {
        let unbounded = title_line_space(gpui::AvailableSpace::MaxContent);
        let title = self.title.layout_as_root(unbounded, window, cx);
        let trailing = self
            .trailing
            .as_mut()
            .map(|trailing| trailing.layout_as_root(unbounded, window, cx));
        let natural_width = title.width + trailing.map_or(px(0.), |size| self.gap + size.width);
        let natural_height = trailing.map_or(title.height, |size| size.height.max(title.height));
        let style = gpui::Style {
            flex_shrink: 1.,
            min_size: gpui::size(px(0.).into(), gpui::Length::Auto),
            ..Default::default()
        };
        let layout_id = window.request_measured_layout(style, move |known, _, _, _| {
            gpui::size(
                known.width.unwrap_or(natural_width),
                known.height.unwrap_or(natural_height),
            )
        });
        (layout_id, TitleLineNaturalSizes { title, trailing })
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        natural: &mut TitleLineNaturalSizes,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let (title_width, trailing_width) = title_line_widths(
            bounds.size.width,
            natural.title.width,
            natural.trailing.map(|size| size.width),
            self.gap,
        );
        let mut place = |slot: &mut AnyElement, natural: gpui::Size<gpui::Pixels>, width, left| {
            let size = if width < natural.width {
                slot.layout_as_root(
                    title_line_space(gpui::AvailableSpace::Definite(width)),
                    window,
                    cx,
                )
            } else {
                natural
            };
            let top = bounds.origin.y + (bounds.size.height - size.height) / 2.;
            slot.prepaint_at(gpui::point(left, top), window, cx);
        };
        place(&mut self.title, natural.title, title_width, bounds.origin.x);
        if let (Some(trailing), Some(natural), Some(width)) =
            (self.trailing.as_mut(), natural.trailing, trailing_width)
        {
            place(
                trailing,
                natural,
                width,
                bounds.origin.x + title_width + self.gap,
            );
        }
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut TitleLineNaturalSizes,
        _: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        self.title.paint(window, cx);
        if let Some(trailing) = self.trailing.as_mut() {
            trailing.paint(window, cx);
        }
    }
}

pub(crate) fn sidebar_is_compact(sidebar_width: f32) -> bool {
    sidebar_width < SIDEBAR_COMPACT_BELOW
}

pub(super) fn sidebar_row_margin_x(sidebar_width: f32) -> f32 {
    if sidebar_is_compact(sidebar_width) {
        SIDEBAR_COMPACT_ROW_MARGIN_X
    } else {
        SIDEBAR_ROW_MARGIN_X
    }
}

pub(super) fn sidebar_compact_divider(ui: crate::theme::ColorPalette, first: bool) -> gpui::Div {
    div()
        .h(px(if first {
            0.
        } else {
            SIDEBAR_COMPACT_DIVIDER_HEIGHT
        }))
        .px(px(SIDEBAR_COMPACT_DIVIDER_INSET))
        .flex_none()
        .relative()
        .flex()
        .flex_col()
        .justify_center()
        .children((!first).then(|| div().h(px(1.)).w_full().bg(ui.divider_color)))
}

pub(super) fn sidebar_compact_tile(
    id: impl Into<SharedString>,
    radius: gpui::Pixels,
    (icon, color): (&'static str, gpui::Hsla),
    label: SharedString,
    selected: bool,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    let group = SharedString::from(format!("{id}-group"));
    let selector = id.to_string();
    let (resting, _) = sidebar_row_fills(selected);
    let tile = div()
        .id(id)
        .debug_selector(|| selector)
        .mx(px(SIDEBAR_COMPACT_ROW_MARGIN_X))
        .h(px(SIDEBAR_ROW_MIN_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    with_sidebar_row_shape(|| squircle_skin(tile, group, radius, resting, None))
        .child(crate::ui_primitives::button_hover())
        .role(Role::Button)
        .aria_label(label.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
        .on_activate(on_press)
        .child(
            svg()
                .flex_none()
                .size(px(SIDEBAR_COMPACT_ICON_SIZE))
                .path(icon)
                .text_color(color),
        )
}

pub(super) fn sidebar_compact_status(
    id: &'static str,
    icon: &'static str,
    label: SharedString,
    ui: crate::theme::ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(|| label.to_string())
        .role(Role::Status)
        .aria_label(label.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
        .h(px(SIDEBAR_ROW_MIN_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .flex_none()
                .size(px(SIDEBAR_COMPACT_ICON_SIZE))
                .path(icon)
                .text_color(ui.text_muted_color),
        )
}

pub(super) fn sidebar_compact_tile_icon(ui: crate::theme::ColorPalette) -> AnyElement {
    svg()
        .flex_none()
        .size(px(SIDEBAR_COMPACT_ICON_SIZE))
        .path("icons/terminal.svg")
        .text_color(ui.text_muted_color)
        .into_any_element()
}

pub(super) fn sidebar_heading_shell(first: bool) -> gpui::Div {
    div()
        .h(px(if first {
            SIDEBAR_HEADING_FIRST_HEIGHT
        } else {
            SIDEBAR_HEADING_HEIGHT
        }))
        .pl(px(SIDEBAR_HEADING_PADDING_LEFT))
        .justify_center()
        .flex_none()
        .relative()
        .overflow_x_hidden()
        .flex()
        .flex_col()
}

pub(super) fn sidebar_heading_content_width(sidebar_width: f32) -> f32 {
    sidebar_width - SIDEBAR_ROW_MARGIN_X * 2.0 - SIDEBAR_HEADING_PADDING_LEFT
}

pub(super) fn sidebar_heading_button(
    id: SharedString,
    icon: &'static str,
    label: SharedString,
    opacity: f32,
    ui: crate::theme::ColorPalette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(|| selector)
        .flex_none()
        .size(px(SIDEBAR_HEADING_BUTTON_SIZE))
        .rounded(px(SIDEBAR_HEADING_BUTTON_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .opacity(opacity)
        .child(crate::ui_primitives::button_hover())
        .active(move |style| {
            style.bg(ui
                .overlay_tint_color
                .opacity(SIDEBAR_HEADING_BUTTON_PRESS_TINT))
        })
        .role(Role::Button)
        .aria_label(label.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
        .on_activate(on_press)
        .child(
            svg()
                .flex_none()
                .size(px(SIDEBAR_TAB_TEXT_SIZE))
                .path(icon)
                .text_color(ui.text_color),
        )
}

pub(super) fn sidebar_row_shell() -> gpui::Div {
    sidebar_card_shell().overflow_x_hidden()
}

pub(super) fn sidebar_card_shell() -> gpui::Div {
    div()
        .pl(px(SIDEBAR_ROW_PADDING_LEFT))
        .pr(px(SIDEBAR_ROW_PADDING_RIGHT))
        .py(px(SIDEBAR_ROW_PADDING_Y))
        .min_h(px(SIDEBAR_ROW_MIN_HEIGHT))
        .justify_center()
        .flex_none()
        .relative()
        .flex()
        .flex_col()
        .gap(px(SIDEBAR_ROW_GAP))
}

pub(super) fn sidebar_list_row(row: impl IntoElement, amount: f32, height: f32) -> gpui::Div {
    div()
        .flex_none()
        .w_full()
        .opacity(amount)
        .when(amount < 1., |slot| {
            slot.overflow_hidden().h(px(height * amount))
        })
        .child(row)
}

pub(super) fn render_sidebar_indent_guide(ui: crate::theme::ColorPalette) -> gpui::Div {
    let color = ui.text_color.opacity(0.08);
    let left = px(SIDEBAR_ROW_PADDING_LEFT + (SIDEBAR_FOLDER_SLOT_WIDTH / 2.).floor());
    div()
        .absolute()
        .left(left)
        .top(px(-SIDEBAR_ROW_SPACING))
        .bottom_0()
        .w(px(1.))
        .bg(color)
}

pub(super) fn sidebar_cursor_ring(ui: crate::theme::ColorPalette) -> impl IntoElement {
    let radius = activity_tab_radius();
    with_tab_contour(|| {
        crate::ui_primitives::squircle::squircle_border(radius, px(1.), ui.text_color.opacity(0.35))
    })
}

pub(super) fn sidebar_header_button(
    id: &'static str,
    group: &'static str,
    lit: bool,
) -> gpui::Stateful<gpui::Div> {
    crate::ui_primitives::icon_button_frame(
        div().id(id).debug_selector(move || id.into()).group(group),
        gpui::size(
            px(SIDEBAR_HEADER_BUTTON_WIDTH),
            px(SIDEBAR_HEADER_BUTTON_HEIGHT),
        ),
        lit,
    )
}

pub(super) fn sidebar_palette_button(
    id: &'static str,
    group: &'static str,
    glyph: &'static str,
    palette_open: bool,
    ui: crate::theme::ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    let ink = sidebar_header_soft_ink(ui);
    if palette_open {
        return crate::ui_primitives::still_icon_button_frame(
            div().id(id).debug_selector(move || id.into()),
            gpui::size(
                px(SIDEBAR_HEADER_BUTTON_WIDTH),
                px(SIDEBAR_HEADER_BUTTON_HEIGHT),
            ),
        )
        .child(sidebar_header_glyph(glyph, group, ink, ink));
    }
    sidebar_header_button(id, group, false).child(sidebar_header_glyph(
        glyph,
        group,
        ink,
        ui.text_color,
    ))
}

pub(super) fn sidebar_header_soft_ink(ui: crate::theme::ColorPalette) -> gpui::Hsla {
    ui.text_muted_color
        .opacity(crate::app::constants::SIDEBAR_HEADER_ICON_OPACITY)
}

pub(super) fn sidebar_header_glyph(
    path: &'static str,
    group: &'static str,
    ink: gpui::Hsla,
    hovered_ink: gpui::Hsla,
) -> gpui::Svg {
    gpui::svg()
        .path(path)
        .size(px(SIDEBAR_HEADER_ICON_WIDTH))
        .flex_none()
        .text_color(ink)
        .group_hover(group, move |style| style.text_color(hovered_ink))
}

pub(crate) fn sidebar_text_ink_axis(font_size: f32, ink_height_em: f32) -> f32 {
    SIDEBAR_ROW_LINE_HEIGHT / 2.
        + font_size * (GEIST_ASCENT_EM - GEIST_DESCENT_EM - ink_height_em) / 2.
}

pub(crate) fn sidebar_glyph_top(glyph_size: f32) -> f32 {
    ((SIDEBAR_ROW_LINE_HEIGHT - glyph_size) / 2.).ceil()
}

pub(super) fn sidebar_lane_glyph_top() -> f32 {
    sidebar_glyph_top(SIDEBAR_LANE_GLYPH_SIZE)
}

pub(super) fn sidebar_lane_glyph_center() -> f32 {
    sidebar_lane_glyph_top() + SIDEBAR_LANE_GLYPH_SIZE / 2.
}

pub(super) fn sidebar_hover_revealed_glyph_button(
    id: SharedString,
    icon: &'static str,
    label: SharedString,
    reveal: f32,
    trailing_space: f32,
    ui: crate::theme::ColorPalette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let full_width = SIDEBAR_LANE_GLYPH_SIZE + trailing_space;
    div()
        .flex_none()
        .w(px(full_width * reveal))
        .h(px(SIDEBAR_ROW_LINE_HEIGHT))
        .when(reveal < 1., |slot| slot.overflow_hidden())
        .child(
            div()
                .relative()
                .flex_none()
                .w(px(full_width))
                .h(px(SIDEBAR_ROW_LINE_HEIGHT))
                .opacity(reveal)
                .child(
                    sidebar_glyph_button(id, icon, label, ui, on_press)
                        .absolute()
                        .left(px(-SIDEBAR_GLYPH_HOVER_SIDE_INSET))
                        .top(px((SIDEBAR_ROW_LINE_HEIGHT - SIDEBAR_GLYPH_HOVER_SIZE) / 2.)),
                ),
        )
}

pub(super) fn sidebar_glyph_button(
    id: SharedString,
    icon: &'static str,
    label: SharedString,
    ui: crate::theme::ColorPalette,
    on_press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let group = SharedString::from(format!("{id}-hover"));
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(|| selector)
        .group(group.clone())
        .size(px(SIDEBAR_GLYPH_HOVER_SIZE))
        .flex()
        .items_start()
        .justify_center()
        .role(Role::Button)
        .aria_label(label.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
        .on_activate(on_press)
        .child(crate::ui_primitives::button_hover())
        .child(
            svg()
                .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                .mt(px(sidebar_lane_glyph_top()
                    - (SIDEBAR_ROW_LINE_HEIGHT - SIDEBAR_GLYPH_HOVER_SIZE) / 2.))
                .flex_none()
                .path(icon)
                .text_color(ui.text_muted_color)
                .group_hover(group, move |style| style.text_color(ui.text_color)),
        )
}

pub(super) fn tabular_numerals() -> gpui::FontFeatures {
    const TABULAR: gpui::FontFeatureTag = gpui::FontFeatureTag::expect_valid(*b"tnum");
    gpui::FontFeatures::new([(TABULAR, 1)])
}

pub(super) fn render_diffstat_counts(
    stats: &crate::workspace::GitDiffStats,
    ui: crate::theme::ColorPalette,
) -> gpui::Div {
    let counts = [
        ("+", stats.insertions, ui.added_color),
        ("−", stats.deletions, ui.deleted_color),
    ];
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .text_size(crate::ui_primitives::LABEL_SM)
        .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
        .font_features(tabular_numerals())
        .children(counts.into_iter().filter(|&(_, count, _)| count > 0).map(
            |(sign, count, color)| {
                div()
                    .flex()
                    .items_center()
                    .text_color(color)
                    .child(
                        div()
                            .text_size(crate::ui_primitives::BODY)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(sign),
                    )
                    .child(count.to_string())
            },
        ))
}

impl PaneFlowApp {
    pub(super) fn inline_rename_field(&self, ui: crate::theme::ColorPalette) -> gpui::Div {
        div()
            .flex_1()
            .min_w_0()
            .overflow_x_hidden()
            .text_color(ui.text_color)
            .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
            .bg(ui.chrome_color)
            .px_1()
            .rounded_sm()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .debug_selector(|| "tab-rename-field".to_string())
            .child(self.rename_input.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui::{
        AvailableSpace, InteractiveElement, ParentElement, Styled, TestAppContext, div, point, px,
        size,
    };

    #[gpui::test]
    fn zero_counts_take_no_room_in_the_sidebar(cx: &mut TestAppContext) {
        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        let mut width = |insertions, deletions| {
            let stats = crate::workspace::GitDiffStats {
                insertions,
                deletions,
                ..Default::default()
            };
            cx.draw(
                point(px(0.), px(0.)),
                size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                |_, _| {
                    div().flex().child(
                        render_diffstat_counts(&stats, crate::theme::active_palette())
                            .debug_selector(|| "counts".into()),
                    )
                },
            );
            cx.debug_bounds("counts").unwrap().size.width
        };
        assert_eq!(width(0, 0), px(0.));
        let added = width(484, 0);
        let deleted = width(0, 78);
        assert!(added > px(0.) && deleted > px(0.));
        assert_eq!(width(484, 78), added + px(6.) + deleted);
    }

    #[gpui::test]
    fn row_glyphs_share_the_row_vertical_center(cx: &mut TestAppContext) {
        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(SIDEBAR_WIDTH)),
                AvailableSpace::Definite(px(100.)),
            ),
            |_, _| {
                sidebar_row_shell()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(SIDEBAR_FOLDER_SLOT_WIDTH))
                                    .debug_selector(|| "folder".into()),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                                    .debug_selector(|| "title".into())
                                    .child("paneflow"),
                            )
                            .child(
                                div().flex_none().h(px(SIDEBAR_ROW_LINE_HEIGHT)).child(
                                    div()
                                        .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                                        .mt(px(sidebar_lane_glyph_top()))
                                        .debug_selector(|| "action".into()),
                                ),
                            ),
                    )
                    .debug_selector(|| "row".into())
            },
        );

        let row = cx.debug_bounds("row").expect("row not painted");
        for selector in ["folder", "title"] {
            let glyph = cx.debug_bounds(selector).expect("glyph not painted");
            assert_eq!(
                glyph.center().y,
                row.center().y,
                "{selector} is off the row's vertical center"
            );
        }
        let action = cx.debug_bounds("action").expect("action not painted");
        assert_eq!(
            action.center().y,
            row.center().y + px(0.5),
            "an odd-sized action glyph takes the whole pixel just below the row's center"
        );
    }

    #[gpui::test]
    fn a_single_line_row_is_thirty_two_pixels_tall(cx: &mut TestAppContext) {
        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(SIDEBAR_WIDTH)),
                AvailableSpace::Definite(px(100.)),
            ),
            |_, _| {
                sidebar_row_shell()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(div().flex_none().size(px(SIDEBAR_FOLDER_SLOT_WIDTH)))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                                    .child("paneflow"),
                            ),
                    )
                    .debug_selector(|| "row".into())
            },
        );

        let bounds = cx.debug_bounds("row").expect("row not painted");
        assert_eq!(
            bounds.size.height,
            px((SIDEBAR_ROW_LINE_HEIGHT + 2. * SIDEBAR_ROW_PADDING_Y).max(32.)),
            "a title line must not let the font's own line height set the row height"
        );
        assert_eq!(bounds.size.height, px(32.));
        assert!(
            crate::app::constants::RAIL_ROW_RADIUS <= bounds.size.height / 2.,
            "row corner {:?} exceeds half of a {:?} row",
            crate::app::constants::RAIL_ROW_RADIUS,
            bounds.size.height
        );
    }

    #[gpui::test]
    fn sidebar_workspace_rows_keep_height_when_list_overflows(cx: &mut TestAppContext) {
        const ROWS: [&str; 8] = [
            "sidebar-row-0",
            "sidebar-row-1",
            "sidebar-row-2",
            "sidebar-row-3",
            "sidebar-row-4",
            "sidebar-row-5",
            "sidebar-row-6",
            "sidebar-row-7",
        ];

        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(240.)),
                AvailableSpace::Definite(px(200.)),
            ),
            |_, _| {
                let mut list = div()
                    .w(px(240.))
                    .h(px(200.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(4.));

                for selector in ROWS {
                    list = list.child(
                        sidebar_row_shell()
                            .child(div().h(px(20.)).flex_none())
                            .child(div().h(px(14.)).flex_none())
                            .debug_selector(move || selector.into()),
                    );
                }
                list
            },
        );

        for selector in ROWS {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} not painted"));
            assert_eq!(bounds.size.height, px(49.), "{selector}");
        }
    }

    #[test]
    fn a_lane_glyph_sits_on_the_whole_pixel_below_the_line_center() {
        assert_eq!(sidebar_lane_glyph_top(), 5.);
        assert!((sidebar_lane_glyph_center() - SIDEBAR_ROW_LINE_HEIGHT / 2.).abs() <= 0.5);
        let word_axis =
            sidebar_text_ink_axis(crate::ui_primitives::LABEL_XS.as_f32(), GEIST_X_HEIGHT_EM);
        assert_eq!((sidebar_lane_glyph_center() - word_axis).round(), 0.);
    }

    struct RevealHarness {
        reveal: f32,
    }

    impl gpui::Render for RevealHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .flex()
                .flex_row()
                .child(sidebar_hover_revealed_glyph_button(
                    "reveal-close".into(),
                    "icons/close.svg",
                    "Close tab".into(),
                    self.reveal,
                    SIDEBAR_TITLE_ROW_GAP,
                    crate::theme::active_palette(),
                    |_, _, _| {},
                ))
                .child(
                    div()
                        .flex_none()
                        .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                        .debug_selector(|| "lane".into()),
                )
        }
    }

    struct HiddenGlyphHarness {
        pressed: usize,
        lane_clicked: usize,
    }

    impl gpui::Render for HiddenGlyphHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .flex()
                .flex_row()
                .p(px(20.))
                .child(sidebar_hover_revealed_glyph_button(
                    "hidden-new-tab".into(),
                    "icons/plus.svg",
                    "New tab in api".into(),
                    0.,
                    SIDEBAR_TITLE_ROW_GAP,
                    crate::theme::active_palette(),
                    cx.listener(|this, _, _, cx| {
                        this.pressed += 1;
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .id("lane")
                        .flex_none()
                        .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                        .debug_selector(|| "lane".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lane_clicked += 1;
                            cx.notify();
                        })),
                )
        }
    }

    struct OverhangHarness {
        settled: bool,
        pressed: usize,
    }

    impl gpui::Render for OverhangHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let amount = if self.settled { 1. } else { 0.5 };
            let row = div().relative().h(px(32.)).child(
                div()
                    .id("overhang")
                    .absolute()
                    .left(px(SIDEBAR_ROW_PADDING_LEFT))
                    .top(px(-SIDEBAR_ROW_SPACING))
                    .bottom_0()
                    .w(px(4.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pressed += 1;
                        cx.notify();
                    })),
            );
            div()
                .pt(px(20.))
                .w(px(200.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(SIDEBAR_ROW_SPACING))
                        .debug_selector(|| "spacing".into()),
                )
                .child(sidebar_list_row(row, amount, 32.))
        }
    }

    #[gpui::test]
    fn a_settled_sidebar_row_lets_its_indent_guide_reach_across_the_spacing_above(
        cx: &mut TestAppContext,
    ) {
        for (settled, expected) in [(true, 1), (false, 0)] {
            let (view, mut cx) = cx.add_window_view(move |_, _| OverhangHarness {
                settled,
                pressed: 0,
            });
            let cx = &mut cx;
            cx.update(|window, cx| window.draw(cx));
            let spacing = cx.debug_bounds("spacing").expect("spacing not painted");
            cx.simulate_click(
                point(px(SIDEBAR_ROW_PADDING_LEFT + 2.), spacing.center().y),
                gpui::Modifiers::default(),
            );
            cx.run_until_parked_with_frame();
            assert_eq!(
                view.read_with(cx, |harness, _| harness.pressed),
                expected,
                "a row settled {settled} shows what overhangs into the spacing above it"
            );
        }
    }

    struct RevealedGlyphRowHarness {
        pressed: usize,
    }

    impl gpui::Render for RevealedGlyphRowHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let button = sidebar_hover_revealed_glyph_button(
                "revealed-new-tab".into(),
                "icons/plus.svg",
                "New tab in api".into(),
                1.,
                SIDEBAR_GLYPH_EDGE_SPACE,
                crate::theme::active_palette(),
                cx.listener(|this, _, _, cx| {
                    this.pressed += 1;
                    cx.notify();
                }),
            );
            let row_width = 240.;
            div().p(px(20.)).child(
                sidebar_row_shell()
                    .w(px(row_width))
                    .debug_selector(|| "row".into())
                    .child(
                        sidebar_title_row(
                            row_width - SIDEBAR_ROW_PADDING_LEFT - SIDEBAR_ROW_PADDING_RIGHT,
                            div().line_height(px(SIDEBAR_ROW_LINE_HEIGHT)).child("api"),
                            sidebar_row_trailing(button, None, 1.),
                        )
                        .debug_selector(|| "title-row".into()),
                    ),
            )
        }
    }

    #[gpui::test]
    fn a_revealed_glyph_hover_pill_sits_as_far_from_the_row_edge_as_from_its_top_and_bottom(
        cx: &mut TestAppContext,
    ) {
        let (view, mut cx) = cx.add_window_view(|_, _| RevealedGlyphRowHarness { pressed: 0 });
        let cx = &mut cx;
        cx.update(|window, cx| window.draw(cx));
        let row = cx.debug_bounds("row").expect("row not painted");
        let title_row = cx.debug_bounds("title-row").expect("title row not painted");
        let button = cx
            .debug_bounds("revealed-new-tab")
            .expect("the revealed button is laid out");
        assert_eq!(row.size.height, px(32.));
        assert_eq!(
            button.size,
            size(px(SIDEBAR_GLYPH_HOVER_SIZE), px(SIDEBAR_GLYPH_HOVER_SIZE))
        );
        let insets = (
            button.top() - row.top(),
            row.bottom() - button.bottom(),
            row.right() - button.right(),
        );
        assert_eq!(
            insets,
            (px(6.), px(6.), px(6.)),
            "top, bottom and right insets of the hover pill inside its row"
        );
        assert!(
            button.right() > title_row.right(),
            "the pill reaches past the title row into the row padding"
        );
        for edge in [
            point(button.left() + px(1.), button.center().y),
            point(button.right() - px(1.), button.center().y),
        ] {
            cx.simulate_click(edge, gpui::Modifiers::default());
            cx.run_until_parked_with_frame();
        }
        assert_eq!(
            view.read_with(cx, |harness, _| harness.pressed),
            2,
            "both edges of the hover pill press the button, the one past the title row included"
        );
        let glyph_top = button.top() + px(sidebar_lane_glyph_top())
            - px((SIDEBAR_ROW_LINE_HEIGHT - SIDEBAR_GLYPH_HOVER_SIZE) / 2.);
        assert_eq!(
            glyph_top,
            title_row.top() + px(sidebar_lane_glyph_top()),
            "the glyph keeps the vertical position of the other row glyphs"
        );
    }

    #[test]
    fn an_active_sidebar_row_rests_in_the_color_an_inactive_row_takes_on_hover() {
        let (active_resting, active_hovered) = sidebar_row_fills(true);
        let (inactive_resting, inactive_hovered) = sidebar_row_fills(false);
        assert_eq!(inactive_resting, None);
        assert_eq!(
            active_hovered, None,
            "an active row does not change on hover"
        );
        assert_eq!(
            active_resting, inactive_hovered,
            "the active fill and the hover fill are one color"
        );
    }

    #[test]
    fn the_header_fits_whole_slots_after_the_brand_and_a_narrow_sidebar_shows_none() {
        use crate::app::sidebar::sidebar_title_action_slots as slots;
        assert_eq!(slots(240., 0., 0.), 6);
        assert_eq!(slots(240., 100., 0.), 5);
        assert_eq!(slots(120., 0., 0.), 1);
        assert_eq!(slots(119.9, 0., 0.), 0);
        assert!(sidebar_is_compact(119.9) && !sidebar_is_compact(120.));
    }

    struct FocusedTab;

    impl gpui::Render for FocusedTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let ui = crate::theme::active_palette();
            div()
                .relative()
                .w(px(200.))
                .h(px(32.))
                .child(sidebar_tab_surface(ui, false))
        }
    }

    #[gpui::test]
    fn focused_tab_paints_one_full_radius_fill_in_rounded(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::ui_primitives::interface_style::set_interface_style(
                paneflow_config::schema::InterfaceStyle::Rounded,
                cx,
            )
        });
        let (_view, mut cx) = cx.add_window_view(|_, _| FocusedTab);
        let cx = &mut cx;
        cx.simulate_resize(size(px(240.), px(64.)));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
            let scale = window.scale_factor();
            let bounds = gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(200.), px(32.)))
                .scale(scale);
            let quads = window.painted_quads();
            let fill =
                gpui::Background::from(sidebar_selected_fill(crate::theme::active_palette()));
            let mut fills = quads.iter().filter(|q| {
                q.bounds == bounds
                    && q.background == fill
                    && q.content_mask.bounds.contains(&bounds.origin)
            });
            assert_eq!(
                fills.next().expect("tab fill").corner_radii.top_left.0,
                16. * scale
            );
            assert!(fills.next().is_none());
        });
    }

    #[test]
    fn the_focused_tab_lifts_only_dark_fills() {
        let ui = crate::theme::active_palette();
        let dark = crate::theme::ColorPalette {
            background: gpui::black(),
            tooltip_background_color: gpui::rgb(0x2b2b2b).into(),
            ..ui
        };
        let fill = sidebar_selected_fill(dark).to_rgb();
        let lifted = 1.5 * f32::from(0x2b_u8) / 255.;
        assert!((fill.r - lifted).abs() < 0.002, "{fill:?}");
        assert_eq!(fill.a, 1.);

        let light = crate::theme::ColorPalette {
            background: gpui::white(),
            tooltip_background_color: gpui::white(),
            ..ui
        };
        assert_eq!(
            sidebar_selected_fill(light).to_rgb(),
            gpui::white().to_rgb()
        );
    }

    #[test]
    fn tab_overrides_only_change_the_target_rows() {
        use crate::ui_primitives::interface_style::{Shape, scoped, shape};
        use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};
        for global in [Shape::Classic, Shape::Rounded] {
            scoped(global, || {
                let radii = || (sidebar_tab_radius(), activity_tab_radius());
                assert_eq!(with_tab_style(None, radii), radii());
                assert_eq!(
                    with_tab_style(Some(Rounded), radii),
                    (gpui::Pixels::MAX, px(16.))
                );
                assert_eq!(
                    with_tab_style(Some(Classic), radii),
                    (
                        crate::ui_primitives::ROW_RADIUS,
                        crate::ui_primitives::ROW_RADIUS
                    )
                );
                assert_eq!(shape(), global);
            });
        }
    }

    #[gpui::test]
    fn revealed_glyph_uses_the_new_session_hover_in_both_styles(cx: &mut TestAppContext) {
        use crate::ui_primitives::squircle::take_continuous_fills;
        use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};
        let (_, mut cx) = cx.add_window_view(|_, _| RevealedGlyphRowHarness { pressed: 0 });
        let cx = &mut cx;
        for style in [Classic, Rounded] {
            cx.update(|window, cx| {
                crate::ui_primitives::set_reduce_motion(true, cx);
                crate::ui_primitives::interface_style::set_interface_style(style, cx);
                window.refresh();
                window.draw(cx);
            });
            let button = cx.debug_bounds("revealed-new-tab").unwrap();
            cx.simulate_mouse_move(button.center(), None, gpui::Modifiers::none());
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| {
                window.refresh();
                take_continuous_fills();
                window.draw(cx);
            });
            assert!(
                take_continuous_fills().iter().any(|(bounds, corners, _)| {
                    *bounds == button && *corners == gpui::Corners::all(px(8.))
                }),
                "{style:?}"
            );
        }
    }

    #[gpui::test]
    fn a_glyph_hidden_until_hover_keeps_a_pressable_size_without_taking_the_pointer(
        cx: &mut TestAppContext,
    ) {
        let (view, mut cx) = cx.add_window_view(|_, _| HiddenGlyphHarness {
            pressed: 0,
            lane_clicked: 0,
        });
        let cx = &mut cx;
        cx.update(|window, cx| window.draw(cx));
        let button = cx
            .debug_bounds("hidden-new-tab")
            .expect("the hidden button is laid out");
        assert_eq!(
            button.size,
            size(px(SIDEBAR_GLYPH_HOVER_SIZE), px(SIDEBAR_GLYPH_HOVER_SIZE)),
            "an accessibility client sees the hidden button at its revealed size"
        );
        let lane = cx.debug_bounds("lane").expect("lane not painted");
        assert_eq!(
            lane.left(),
            button.left() + px((SIDEBAR_GLYPH_HOVER_SIZE - SIDEBAR_LANE_GLYPH_SIZE) / 2.),
            "the hidden button still takes no room in the row"
        );
        cx.simulate_click(lane.center(), gpui::Modifiers::default());
        cx.run_until_parked_with_frame();
        assert_eq!(
            view.read_with(cx, |harness, _| (harness.pressed, harness.lane_clicked)),
            (0, 1),
            "a pointer over the hidden button reaches what the row shows there"
        );
    }

    #[gpui::test]
    fn a_revealed_glyph_pushes_the_lane_by_its_reveal_progress(cx: &mut TestAppContext) {
        for (reveal, lane_left) in [
            (0., 0.),
            (0.5, (SIDEBAR_LANE_GLYPH_SIZE + SIDEBAR_TITLE_ROW_GAP) / 2.),
            (1., SIDEBAR_LANE_GLYPH_SIZE + SIDEBAR_TITLE_ROW_GAP),
        ] {
            let (_view, mut cx) = cx.add_window_view(move |_, _| RevealHarness { reveal });
            let cx = &mut cx;
            cx.update(|window, cx| {
                window.draw(cx);
            });
            assert_eq!(
                cx.debug_bounds("lane").expect("lane not painted").left(),
                px(lane_left),
                "reveal {reveal}"
            );
        }
    }

    struct TitleRowHarness {
        reveal: f32,
    }

    impl gpui::Render for TitleRowHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let title = div()
                .debug_selector(|| "row-title".into())
                .flex_initial()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .child("Sidebar title written to sit right at the truncation edge of its row");
            let close = div()
                .flex_none()
                .w(px(SIDEBAR_LANE_GLYPH_SIZE * self.reveal))
                .h(px(SIDEBAR_ROW_LINE_HEIGHT));
            div().child(sidebar_title_row(
                300.,
                div().child(title),
                sidebar_row_trailing(close, None, self.reveal),
            ))
        }
    }

    fn title_right_at(cx: &mut TestAppContext, reveal: f32) -> gpui::Pixels {
        let (_view, mut cx) = cx.add_window_view(move |_, _| TitleRowHarness { reveal });
        let cx = &mut cx;
        cx.simulate_resize(size(px(500.), px(100.)));
        cx.update(|window, cx| window.draw(cx));
        cx.debug_bounds("row-title").expect("title painted").right()
    }

    #[gpui::test]
    fn a_resting_row_gives_its_title_the_whole_line(cx: &mut TestAppContext) {
        let right = title_right_at(cx, 0.);
        assert!(
            right >= px(300.) - px(0.5),
            "a hidden close button keeps no gap at rest, the title ends at {right:?} of 300"
        );
    }

    #[gpui::test]
    fn a_hovered_row_yields_exactly_the_close_button_and_its_gap(cx: &mut TestAppContext) {
        let right = title_right_at(cx, 1.);
        let expected = px(300. - SIDEBAR_TITLE_ROW_GAP - SIDEBAR_LANE_GLYPH_SIZE);
        assert!(
            (right - expected).abs() <= px(0.5),
            "the title ends at {right:?}, expected {expected:?}"
        );
    }

    #[cfg(target_os = "linux")]
    const TRUNCATED_TITLE: &str = "A workspace title long enough to be cut";

    #[cfg(target_os = "linux")]
    #[derive(Default)]
    struct PaintedTitleRow {
        title: Option<gpui::TextLayout>,
        branch: Option<gpui::TextLayout>,
    }

    #[cfg(target_os = "linux")]
    struct ResizedTitleRow {
        width: f32,
        painted: std::rc::Rc<std::cell::RefCell<PaintedTitleRow>>,
    }

    #[cfg(target_os = "linux")]
    impl gpui::Render for ResizedTitleRow {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let title_text = gpui::StyledText::new(TRUNCATED_TITLE);
            let branch_text = gpui::StyledText::new("main");
            *self.painted.borrow_mut() = PaintedTitleRow {
                title: Some(title_text.layout().clone()),
                branch: Some(branch_text.layout().clone()),
            };
            let title = div()
                .flex_initial()
                .max_w_full()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(title_text);
            let branch = div().flex_none().whitespace_nowrap().child(branch_text);
            div()
                .font_family("Geist")
                .text_size(px(14.))
                .child(sidebar_title_row(
                    self.width,
                    div().child(sidebar_title_with_trailing(
                        title,
                        Some(branch),
                        SIDEBAR_BRANCH_GAP,
                    )),
                    div(),
                ))
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_title_truncated_by_a_narrow_row_regains_its_text_once_the_row_widens() {
        let mut cx = gpui::TestAppContext::builder()
            .with_text_system(std::sync::Arc::new(
                gpui_renderer_wgpu::CosmicTextSystem::new("Geist"),
            ))
            .with_assets(std::sync::Arc::new(crate::assets::Assets))
            .build();
        cx.update(|cx| crate::assets::Assets.load_fonts(cx))
            .expect("the embedded fonts load");
        let painted = std::rc::Rc::new(std::cell::RefCell::new(PaintedTitleRow::default()));
        let shared = painted.clone();
        let window = cx
            .open_headless_window(size(px(800.), px(100.)), move |_, cx| {
                cx.new(|_| ResizedTitleRow {
                    width: 60.,
                    painted: shared,
                })
            })
            .expect("a headless window");
        let mut frames = Vec::new();
        for width in [60., 600., 600., 60., 60., 600., 60., 600., 120., 600.] {
            cx.update_window(window.into(), |root, window, cx| {
                let root = root.downcast::<ResizedTitleRow>().expect("the row root");
                root.update(cx, |row, cx| {
                    row.width = width;
                    cx.notify();
                });
                window.draw(cx);
            })
            .expect("an open window");
            let painted = painted.borrow();
            let title = painted.title.as_ref().expect("the title was laid out");
            let branch = painted.branch.as_ref().expect("the branch was laid out");
            frames.push((
                width,
                title.wrapped_text(),
                title.bounds().size.width,
                branch.bounds().size.width,
            ));
        }
        let (_, _, natural_title, natural_branch) = frames
            .iter()
            .find(|(_, text, _, _)| text == TRUNCATED_TITLE)
            .cloned()
            .expect("some frame paints the whole title");
        let natural = natural_title.as_f32() + SIDEBAR_BRANCH_GAP + natural_branch.as_f32();
        assert!(
            natural > 120. && natural < 600.,
            "the row widths must straddle the title's natural width {natural}: {frames:?}"
        );
        for (width, text, _, _) in &frames {
            if *width < natural {
                assert!(
                    text != TRUNCATED_TITLE && text.ends_with('\u{2026}'),
                    "a {width} px row narrower than {natural} px painted {text:?}: {frames:?}"
                );
            } else {
                assert_eq!(
                    text, TRUNCATED_TITLE,
                    "a {width} px row wider than {natural} px painted {text:?}: {frames:?}"
                );
            }
        }
    }
}
