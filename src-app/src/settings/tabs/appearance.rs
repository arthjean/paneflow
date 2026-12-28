use gpui::{
    ClickEvent, Context, CursorStyle, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div, img, prelude::*, px,
};

use paneflow_config::schema::{AppIcon, BackgroundStyle, InterfaceStyle};

use crate::GeneralDropdown;
use crate::PaneFlowApp;
use crate::settings::components::{
    deferred_select_menu, select_chevron, select_menu, select_option, select_trigger,
};
use crate::settings::kit::{self, Ink, Size, Text, Tone};
use crate::settings::search::{self, Block, SearchCard};
use crate::theme::PaletteAppearance;
use crate::ui_primitives::interface_style::with_rounded_shape;
use crate::ui_primitives::squircle::{squircle_path, squircle_stroke_path};
use crate::ui_primitives::{AccessibleControlExt, AnimatedHoverExt};

const THEME_TILE_WIDTH: f32 = 120.;
const THEME_STRIP_NOTCH: f32 = 40.;
const THEME_STRIP_LINES_PER_NOTCH: f32 = if cfg!(target_os = "macos") { 1. } else { 3. };
const THEME_STRIP_GLIDE_SECONDS: f32 = 0.2;
const THEME_STRIP_GLIDE_RATE: f32 = 5.;
const THEME_STRIP_GLIDE_SNAP: f32 = 0.05;
const THEME_STRIP_MOVED_ELSEWHERE: f32 = 0.5;
const THEME_TILE_HEIGHT: f32 = 72.;
const THEME_TILE_RADIUS: f32 = 16.;
const THEME_TILE_RING_GAP: f32 = 2.;
const THEME_TILE_RING_WIDTH: f32 = 3.;
const THEME_TILE_RING_OUTSET: f32 = THEME_TILE_RING_GAP + THEME_TILE_RING_WIDTH;
const THEME_TILE_GAP: f32 = 12.;
const THEME_TILE_HEAD_LEFT: f32 = 13.;
const THEME_TILE_HEAD_RIGHT: f32 = 17.;
const THEME_TILE_HEAD_TOP: f32 = 13.;
const THEME_TILE_HEAD_HEIGHT: f32 = 24.;
const THEME_TILE_SAMPLE_SIZE: f32 = 20.;
const THEME_TILE_CHIP_WIDTH: f32 = 26.;
const THEME_TILE_CHIP_TEXT: f32 = 15.;
const THEME_TILE_CHIP_RADIUS: f32 = 5.;
const THEME_TILE_CURSOR_WIDTH: f32 = 13.;
const THEME_TILE_CURSOR_RADIUS: f32 = 4.;
const THEME_TILE_CURSOR_GAP: f32 = 7.;
const THEME_TILE_CURSOR_MARK_WIDTH: f32 = 7.;
const THEME_TILE_CURSOR_MARK_HEIGHT: f32 = 2.;
const THEME_TILE_CURSOR_MARK_BOTTOM: f32 = 3.;
const THEME_TILE_DOTS_TOP: f32 = 50.;
const THEME_TILE_DOT: f32 = 15.;
const THEME_TILE_DOT_PITCH: f32 = 13.;
const THEME_TILE_DOT_HALO: f32 = 2.;
const THEME_TILE_DOT_COUNT: usize = 8;
const THEME_TILE_DOTS_LEFT: f32 =
    (THEME_TILE_WIDTH - THEME_TILE_DOT - THEME_TILE_DOT_PITCH * (THEME_TILE_DOT_COUNT - 1) as f32)
        / 2.;
const THEME_TILE_NAME_GAP: f32 = 8.;
const THEME_STRIP_PADDING: f32 = 16.;
const THEME_STRIP_PADDING_BOTTOM: f32 = 12.;
const THEME_STRIP_TITLE_SIZE: f32 = 14.;
const THEME_STRIP_TITLE_LINE: f32 = 20.;
const THEME_STRIP_TITLE_GAP: f32 = 20. - THEME_TILE_RING_OUTSET;
const THEME_STRIP_BAR_GAP: f32 = 15.;
const THEME_STRIP_BAR: f32 = 6.;
const THEME_STRIP_TERMS: &[&str] = &["Light Mode", "Dark Mode", "Palette", "Color palette"];

const APP_ICON_CARD_WIDTH: f32 = 88.;
const APP_ICON_CARD_HEIGHT: f32 = 64.;
const APP_ICON_CARD_GAP: f32 = 16.;
const APP_ICON_SIZE: f32 = 40.;

impl PaneFlowApp {
    pub(crate) fn render_appearance_content(
        &self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let reset = kit::button(
            "reset-theme",
            "Reset to default",
            Tone::Ghost,
            Size::Small,
            ink,
        )
        .on_activate(cx.listener(|this, _: &ClickEvent, _w, cx| {
            this.reset_theme_selection(cx);
        }));
        let (theme_matched, theme_rows) = SearchCard::new()
            .row(
                &search::THEME_APPEARANCE,
                self.render_appearance_select(window, ink, ui, cx),
            )
            .row(
                &search::ADAPTIVE_COLOR_PALETTE,
                self.appearance_toggle_row(
                    "adaptive-color-palette-toggle",
                    &search::ADAPTIVE_COLOR_PALETTE,
                    self.cached_config.adaptive_color_palette_enabled(),
                    "adaptive_color_palette",
                    ink,
                    cx,
                ),
            )
            .into_rows();
        let active = self.active_appearance(window.appearance());
        let palette_terms: Vec<&str> = THEME_STRIP_TERMS
            .iter()
            .copied()
            .chain(crate::theme::palettes().iter().map(|palette| palette.name))
            .collect();
        let (interface_matched, interface_rows) = SearchCard::new()
            .row(
                &search::INTERFACE_STYLE,
                self.render_interface_style_select(ink, ui, cx),
            )
            .row(
                &search::GLASS_PANES,
                self.appearance_toggle_row(
                    "glass-panes-toggle",
                    &search::GLASS_PANES,
                    self.cached_config.glass_panes_enabled(),
                    "glass_panes",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::BACKGROUND_STYLE,
                self.render_background_style_select(ink, ui, cx),
            )
            .into_rows();

        let reduce_motion = self.cached_config.reduce_motion_enabled();
        let comfortable_density = self.cached_config.comfortable_density_enabled();
        let (preferences_matched, preferences_rows) = SearchCard::new()
            .row(
                &search::REDUCE_MOTION,
                self.appearance_toggle_row(
                    "reduce-motion-toggle",
                    &search::REDUCE_MOTION,
                    reduce_motion,
                    "reduce_motion",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::COMFORTABLE_DENSITY,
                self.appearance_toggle_row(
                    "comfortable-density-toggle",
                    &search::COMFORTABLE_DENSITY,
                    comfortable_density,
                    "comfortable_density",
                    ink,
                    cx,
                ),
            )
            .into_rows();

        let mut first = true;
        let theme_block = Block::new("Theme")
            .top_gap(kit::section_gap(&mut first))
            .found(theme_matched)
            .child(kit::section_head_with(ink, "Theme", None, reset))
            .child(div().h(px(kit::SECTION_HEAD_GAP)).flex_none())
            .child(kit::search_group(ink, theme_rows))
            .finish();
        let interface_block = Block::new("Interface")
            .top_gap(kit::section_gap(&mut first))
            .found(interface_matched)
            .gap(kit::SECTION_HEAD_GAP)
            .child(kit::section_head(ink, "Interface", None))
            .child(kit::search_group(ink, interface_rows))
            .finish();
        let palettes_block = Block::new("Palettes")
            .top_gap(kit::section_gap(&mut first))
            .region(
                "theme-palettes",
                &palette_terms,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(kit::CARD_GAP))
                    .child(self.render_theme_strip(PaletteAppearance::Light, active, ui, ink, cx))
                    .child(self.render_theme_strip(PaletteAppearance::Dark, active, ui, ink, cx)),
            )
            .finish();
        let preferences_block = Block::new("Preferences")
            .top_gap(kit::section_gap(&mut first))
            .found(preferences_matched)
            .child(kit::section(
                ink,
                "Preferences",
                None,
                kit::search_group(ink, preferences_rows),
            ))
            .finish();
        div()
            .flex()
            .flex_col()
            .child(theme_block)
            .child(interface_block)
            .child(palettes_block)
            .child(preferences_block)
    }

    fn appearance_toggle_row(
        &self,
        id: &'static str,
        copy: &'static search::SettingCopy,
        on: bool,
        config_key: &'static str,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        kit::row(
            ink,
            None,
            Text::new(copy.title),
            Some(
                kit::switch(id, copy.title, on, ink)
                    .on_activate(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.persist_setting(false, config_key, serde_json::Value::Bool(!on), cx);
                    }))
                    .into_any_element(),
            ),
        )
        .into_any_element()
    }

    fn render_appearance_select(
        &self,
        window: &gpui::Window,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_open = self.general_dropdown == Some(GeneralDropdown::Appearance);
        let current = self.theme_mode;
        let window_appearance = window.appearance();

        let mut trigger = select_trigger("appearance-select", "Appearance", is_open, ui)
            .on_press(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.general_dropdown = if is_open {
                    None
                } else {
                    Some(GeneralDropdown::Appearance)
                };
                this.settings_focus.focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(crate::ui_primitives::BODY)
                    .text_color(ui.text_color)
                    .truncate()
                    .child(theme_mode_label(current)),
            )
            .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu("appearance-list", ui).on_mouse_down_out(cx.listener(
                |this, _, _w, cx| {
                    if this.general_dropdown == Some(GeneralDropdown::Appearance) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                },
            ));
            for (idx, mode) in THEME_MODES.into_iter().enumerate() {
                let label = theme_mode_label(mode);
                menu = menu.option(
                    select_option(("appearance", idx), label, mode == current, ui)
                        .cursor(CursorStyle::Arrow)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(ui.text_color)
                                .child(label),
                        ),
                    cx.listener(move |this, _: &(), _window, cx| {
                        this.general_dropdown = None;
                        this.apply_theme_mode(mode, window_appearance, cx);
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(search::THEME_APPEARANCE.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    fn render_theme_strip(
        &self,
        appearance: PaletteAppearance,
        active: PaletteAppearance,
        ui: crate::theme::ColorPalette,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let chosen = self.chosen_theme(appearance);
        let handle = self.theme_strips.handle(appearance).clone();
        let glide = self.theme_strips.glide(appearance).clone();
        let mut row = div().flex().flex_row().gap(px(THEME_TILE_GAP));
        for palette in crate::theme::palettes_with_appearance(appearance) {
            let name = palette.name;
            row = row.child(theme_tile(*palette, name == chosen, ui, ink).on_activate(
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.apply_chosen_theme(name, window.appearance(), cx);
                }),
            ));
        }
        let strip = theme_strip_scroller(appearance, &handle, &glide, row);

        let mut header = div().flex().flex_row().items_center().gap(px(8.)).child(
            div()
                .text_size(px(THEME_STRIP_TITLE_SIZE))
                .line_height(px(THEME_STRIP_TITLE_LINE))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(ink.primary)
                .child(appearance_title(appearance)),
        );
        if appearance == active {
            header = header.child(kit::badge(ink, "Active"));
        }

        kit::group(ink)
            .px(px(THEME_STRIP_PADDING))
            .pt(px(THEME_STRIP_PADDING))
            .pb(px(THEME_STRIP_PADDING_BOTTOM))
            .on_drag_move::<ThemeStripThumb>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<ThemeStripThumb>, window, cx| {
                    if event.drag(cx).0 != appearance {
                        return;
                    }
                    if this.theme_strips.drag_to(
                        appearance,
                        event.event.position.x,
                        window.scale_factor(),
                    ) {
                        cx.notify();
                    }
                },
            ))
            .child(header)
            .child(div().h(px(THEME_STRIP_TITLE_GAP)).flex_none())
            .child(strip)
            .child(div().h(px(THEME_STRIP_BAR_GAP)).flex_none())
            .child(self.render_theme_strip_bar(appearance, ui, cx))
            .into_any_element()
    }

    fn render_theme_strip_bar(
        &self,
        appearance: PaletteAppearance,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let track = div().relative().w_full().h(px(THEME_STRIP_BAR)).flex_none();
        let Some(thumb) = self.theme_strips.thumb(appearance) else {
            return track.into_any_element();
        };
        track
            .child(
                div()
                    .id(("theme-strip-thumb", appearance_index(appearance)))
                    .absolute()
                    .top_0()
                    .left(px(thumb.left))
                    .w(px(thumb.width))
                    .h(px(THEME_STRIP_BAR))
                    .rounded(px(THEME_STRIP_BAR / 2.))
                    .bg(ui.scrollbar_bar_color)
                    .animated_hover_bg(ui.scrollbar_bar_color, ui.scrollbar_active_color)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _window, cx| {
                            this.theme_strips.begin_drag(appearance, event.position.x);
                            cx.stop_propagation();
                        }),
                    )
                    .on_drag(ThemeStripThumb(appearance), |_, _, _, cx| {
                        cx.new(|_| ThemeStripDragGhost)
                    }),
            )
            .into_any_element()
    }

    fn render_interface_style_select(
        &self,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_open = self.general_dropdown == Some(GeneralDropdown::InterfaceStyle);
        let current = self.cached_config.resolved_interface_style();

        let mut trigger = select_trigger(
            "interface-style-select",
            search::INTERFACE_STYLE.title,
            is_open,
            ui,
        )
        .on_press(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.general_dropdown = if is_open {
                None
            } else {
                Some(GeneralDropdown::InterfaceStyle)
            };
            this.settings_focus.focus(window, cx);
            cx.notify();
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(crate::ui_primitives::BODY)
                .text_color(ui.text_color)
                .truncate()
                .child(current.label()),
        )
        .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu("interface-style-list", ui).on_mouse_down_out(cx.listener(
                |this, _, _w, cx| {
                    if this.general_dropdown == Some(GeneralDropdown::InterfaceStyle) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                },
            ));
            for (idx, &style) in InterfaceStyle::ALL.iter().enumerate() {
                menu = menu.option(
                    select_option(
                        ("interface-style", idx),
                        style.label(),
                        current == style,
                        ui,
                    )
                    .cursor(CursorStyle::Arrow)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui.text_color)
                            .child(style.label()),
                    ),
                    cx.listener(move |this, _: &(), _window, cx| {
                        this.general_dropdown = None;
                        this.apply_interface_style(style, cx);
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(search::INTERFACE_STYLE.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    pub(crate) fn apply_interface_style(&mut self, style: InterfaceStyle, cx: &mut Context<Self>) {
        self.persist_setting(
            false,
            "interface_style",
            serde_json::Value::String(style.wire_str().to_string()),
            cx,
        );
    }

    pub(super) fn render_app_icon_row(
        &self,
        window: &gpui::Window,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let scale_factor = window.scale_factor();
        let current = self.cached_config.resolved_app_icon();
        let cards = AppIcon::ALL.iter().map(|&icon| {
            app_icon_card(icon, current == icon, scale_factor, ui, ink).on_activate(cx.listener(
                move |this, _: &ClickEvent, _window, cx| {
                    this.apply_app_icon(icon, cx);
                },
            ))
        });
        div()
            .id("row-app-icon")
            .flex()
            .flex_col()
            .child(kit::row(ink, None, Text::new(search::APP_ICON.title), None))
            .child(
                div()
                    .id("app-icon-cards")
                    .role(gpui::accesskit::Role::RadioGroup)
                    .aria_label(search::APP_ICON.title)
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(APP_ICON_CARD_GAP))
                    .px(px(kit::ROW_INSET))
                    .pt(px(THEME_TILE_RING_OUTSET))
                    .pb(px(kit::ROW_INSET))
                    .children(cards),
            )
            .into_any_element()
    }

    pub(crate) fn apply_app_icon(&mut self, icon: AppIcon, cx: &mut Context<Self>) {
        self.persist_setting(
            false,
            "app_icon",
            serde_json::Value::String(icon.wire_str().to_string()),
            cx,
        );
    }

    fn render_background_style_select(
        &self,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_open = self.general_dropdown == Some(GeneralDropdown::BackgroundStyle);
        let current = self.cached_config.resolved_background_style();

        let mut trigger =
            select_trigger("background-style-select", "Background style", is_open, ui)
                .on_press(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.general_dropdown = if is_open {
                        None
                    } else {
                        Some(GeneralDropdown::BackgroundStyle)
                    };
                    this.settings_focus.focus(window, cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(crate::ui_primitives::BODY)
                        .text_color(ui.text_color)
                        .truncate()
                        .child(current.label()),
                )
                .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu("background-style-list", ui).on_mouse_down_out(cx.listener(
                |this, _, _w, cx| {
                    if this.general_dropdown == Some(GeneralDropdown::BackgroundStyle) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                },
            ));
            for (idx, &style) in BackgroundStyle::ALL.iter().enumerate() {
                let is_current = current == style;
                menu = menu.option(
                    select_option(("background-style", idx), style.label(), is_current, ui)
                        .cursor(CursorStyle::Arrow)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(ui.text_color)
                                .child(style.label()),
                        ),
                    cx.listener(move |this, _: &(), _window, cx| {
                        this.general_dropdown = None;
                        this.apply_background_style(style, cx);
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(search::BACKGROUND_STYLE.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    pub(crate) fn apply_background_style(
        &mut self,
        style: BackgroundStyle,
        cx: &mut Context<Self>,
    ) {
        self.persist_background_style(style, cx);
    }
}

const THEME_MODES: [crate::ThemeMode; 3] = [
    crate::ThemeMode::System,
    crate::ThemeMode::Light,
    crate::ThemeMode::Dark,
];

fn theme_mode_label(mode: crate::ThemeMode) -> &'static str {
    match mode {
        crate::ThemeMode::System => "System",
        crate::ThemeMode::Light => "Light",
        crate::ThemeMode::Dark => "Dark",
    }
}

fn appearance_title(appearance: PaletteAppearance) -> &'static str {
    match appearance {
        PaletteAppearance::Light => "Light Mode",
        PaletteAppearance::Dark => "Dark Mode",
    }
}

fn appearance_index(appearance: PaletteAppearance) -> usize {
    match appearance {
        PaletteAppearance::Light => 0,
        PaletteAppearance::Dark => 1,
    }
}

fn theme_strip_scroller(
    appearance: PaletteAppearance,
    handle: &gpui::ScrollHandle,
    glide: &StripGlide,
    row: gpui::Div,
) -> gpui::Div {
    div()
        .relative()
        .mx(px(-THEME_TILE_RING_OUTSET))
        .child(theme_strip_wheel_layer(handle.clone(), glide.clone()))
        .child(
            div()
                .id(("theme-strip", appearance_index(appearance)))
                .w_full()
                .flex()
                .overflow_x_scroll()
                .track_scroll(handle)
                .child(
                    row.flex_none()
                        .px(px(THEME_TILE_RING_OUTSET))
                        .pt(px(THEME_TILE_RING_OUTSET)),
                ),
        )
}

fn theme_strip_wheel_layer(handle: gpui::ScrollHandle, glide: StripGlide) -> impl IntoElement {
    gpui::canvas(
        {
            let (handle, glide) = (handle.clone(), glide.clone());
            move |bounds, window, _| {
                if glide.settle_at(&handle, std::time::Instant::now(), window.scale_factor()) {
                    window.request_animation_frame();
                }
                window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
            }
        },
        move |_, hitbox, window, _| {
            let view = window.current_view();
            let (handle, glide) = (handle.clone(), glide.clone());
            window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                    return;
                }
                if glide.wheel_at(
                    &handle,
                    event.delta,
                    std::time::Instant::now(),
                    crate::ui_primitives::reduce_motion(),
                    window.scale_factor(),
                ) {
                    cx.stop_propagation();
                    cx.notify(view);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .right_0()
    .bottom_0()
    .left_0()
}

#[derive(Clone, Copy, Debug)]
struct StripFlight {
    position: f32,
    target: f32,
    at: std::time::Instant,
}

#[derive(Clone, Default)]
pub(crate) struct StripGlide(std::rc::Rc<std::cell::RefCell<Option<StripFlight>>>);

fn strip_scrolled(handle: &gpui::ScrollHandle) -> f32 {
    -f32::from(handle.offset().x)
}

fn strip_track_width(handle: &gpui::ScrollHandle) -> f32 {
    f32::from(handle.bounds().size.width) - 2. * THEME_TILE_RING_OUTSET
}

fn strip_reach(handle: &gpui::ScrollHandle) -> f32 {
    f32::from(handle.max_offset().x).max(0.)
}

fn on_device_pixels(scrolled: f32, handle: &gpui::ScrollHandle, scale: f32) -> f32 {
    let scale = if scale > 0. { scale } else { 1. };
    let reach = (strip_reach(handle) * scale).floor();
    (scrolled * scale).round().clamp(0., reach) / scale
}

fn place_strip(handle: &gpui::ScrollHandle, scrolled: f32, scale: f32) {
    let at = on_device_pixels(scrolled, handle, scale);
    handle.set_offset(gpui::point(px(-at), handle.offset().y));
}

impl StripGlide {
    fn wheel_at(
        &self,
        handle: &gpui::ScrollHandle,
        delta: gpui::ScrollDelta,
        now: std::time::Instant,
        reduce_motion: bool,
        scale: f32,
    ) -> bool {
        let reach = strip_reach(handle);
        if reach <= 0. {
            return false;
        }
        let (distance, glides) = match delta {
            gpui::ScrollDelta::Lines(lines) => {
                let along = if lines.x != 0. { lines.x } else { lines.y };
                (
                    -along / THEME_STRIP_LINES_PER_NOTCH * THEME_STRIP_NOTCH,
                    true,
                )
            }
            gpui::ScrollDelta::Pixels(pixels) => {
                if pixels.x.abs() <= pixels.y.abs() {
                    return false;
                }
                (-f32::from(pixels.x), false)
            }
        };
        if distance == 0. {
            return false;
        }
        let mut flight = self.0.borrow_mut();
        let current = strip_scrolled(handle);
        let target = (flight.map_or(current, |flight| flight.target) + distance).clamp(0., reach);
        if glides && !reduce_motion {
            let position = flight.map_or(current, |flight| flight.position);
            *flight = Some(StripFlight {
                position,
                target,
                at: now,
            });
        } else {
            *flight = None;
            place_strip(handle, target, scale);
        }
        true
    }

    fn settle_at(&self, handle: &gpui::ScrollHandle, now: std::time::Instant, scale: f32) -> bool {
        let mut slot = self.0.borrow_mut();
        let Some(mut flight) = *slot else {
            return false;
        };
        let shown = on_device_pixels(flight.position, handle, scale);
        if (strip_scrolled(handle) - shown).abs() > THEME_STRIP_MOVED_ELSEWHERE {
            *slot = None;
            return false;
        }
        let elapsed = now.saturating_duration_since(flight.at).as_secs_f32();
        let pull = 1. - (-THEME_STRIP_GLIDE_RATE * elapsed / THEME_STRIP_GLIDE_SECONDS).exp();
        flight.target = flight.target.min(strip_reach(handle));
        flight.position += (flight.target - flight.position) * pull;
        flight.at = now;
        let landed = (flight.target - flight.position).abs() <= THEME_STRIP_GLIDE_SNAP;
        if landed {
            flight.position = flight.target;
        }
        place_strip(handle, flight.position, scale);
        *slot = (!landed).then_some(flight);
        !landed
    }

    #[cfg(test)]
    fn is_moving(&self) -> bool {
        self.0.borrow().is_some()
    }
}

fn tile_plate(background: gpui::Hsla, border: gpui::Hsla, ring: Option<gpui::Hsla>) -> gpui::Div {
    div().absolute().inset_0().child(
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                with_rounded_shape(|| {
                    let radius = px(THEME_TILE_RADIUS);
                    if let Some(plate) = squircle_path(bounds, radius) {
                        window.paint_path(plate, background);
                    }
                    if let Some(edge) = squircle_stroke_path(bounds, radius, px(1.)) {
                        window.paint_path(edge, border);
                    }
                    let Some(ring) = ring else {
                        return;
                    };
                    let outset = px(THEME_TILE_RING_OUTSET);
                    if let Some(halo) = squircle_stroke_path(
                        bounds.dilate(outset),
                        radius + outset,
                        px(THEME_TILE_RING_WIDTH),
                    ) {
                        window.paint_path(halo, ring);
                    }
                })
            },
        )
        .size_full(),
    )
}

fn theme_tile_dots(palette: &crate::theme::ColorPalette) -> gpui::Div {
    let background = palette.background;
    div()
        .absolute()
        .top(px(THEME_TILE_DOTS_TOP - THEME_TILE_DOT_HALO))
        .left(px(THEME_TILE_DOTS_LEFT - THEME_TILE_DOT_HALO))
        .children(
            palette.colors[..THEME_TILE_DOT_COUNT]
                .iter()
                .enumerate()
                .rev()
                .map(|(index, &color)| {
                    div()
                        .absolute()
                        .top_0()
                        .left(px(THEME_TILE_DOT_PITCH * index as f32))
                        .p(px(THEME_TILE_DOT_HALO))
                        .rounded_full()
                        .bg(background)
                        .child(
                            div()
                                .flex_none()
                                .size(px(THEME_TILE_DOT))
                                .rounded_full()
                                .bg(color),
                        )
                }),
        )
}

fn theme_tile(
    palette: crate::theme::ColorPalette,
    selected: bool,
    ui: crate::theme::ColorPalette,
    ink: Ink,
) -> gpui::Stateful<gpui::Div> {
    let name = palette.name;
    let sample = div()
        .flex_1()
        .min_w_0()
        .text_size(px(THEME_TILE_SAMPLE_SIZE))
        .line_height(px(THEME_TILE_HEAD_HEIGHT))
        .text_color(palette.foreground)
        .child("Aa");
    let chip = div()
        .flex_none()
        .w(px(THEME_TILE_CHIP_WIDTH))
        .h(px(THEME_TILE_HEAD_HEIGHT))
        .rounded(px(THEME_TILE_CHIP_RADIUS))
        .bg(palette.terminal_selection_background)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(THEME_TILE_CHIP_TEXT))
        .line_height(px(THEME_TILE_HEAD_HEIGHT))
        .text_color(palette.terminal_selection_foreground)
        .child("~/");
    let cursor = div()
        .flex_none()
        .relative()
        .ml(px(THEME_TILE_CURSOR_GAP))
        .w(px(THEME_TILE_CURSOR_WIDTH))
        .h(px(THEME_TILE_HEAD_HEIGHT))
        .rounded(px(THEME_TILE_CURSOR_RADIUS))
        .bg(palette.cursor)
        .child(
            div()
                .absolute()
                .bottom(px(THEME_TILE_CURSOR_MARK_BOTTOM))
                .left(px(
                    (THEME_TILE_CURSOR_WIDTH - THEME_TILE_CURSOR_MARK_WIDTH) / 2.
                ))
                .w(px(THEME_TILE_CURSOR_MARK_WIDTH))
                .h(px(THEME_TILE_CURSOR_MARK_HEIGHT))
                .rounded(px(THEME_TILE_CURSOR_MARK_HEIGHT / 2.))
                .bg(palette.cursor_text),
        );
    let head = div()
        .absolute()
        .top(px(THEME_TILE_HEAD_TOP))
        .left(px(THEME_TILE_HEAD_LEFT))
        .right(px(THEME_TILE_HEAD_RIGHT))
        .h(px(THEME_TILE_HEAD_HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .child(sample)
        .child(chip)
        .child(cursor);
    let frame = div()
        .debug_selector(move || format!("theme-tile-card-{name}"))
        .relative()
        .flex_none()
        .w(px(THEME_TILE_WIDTH))
        .h(px(THEME_TILE_HEIGHT))
        .child(tile_plate(
            palette.background,
            ui.divider_color,
            selected.then_some(ui.accent_color),
        ))
        .child(head)
        .child(theme_tile_dots(&palette));
    named_tile(
        SharedString::from(format!("theme-tile-{name}")),
        name,
        selected,
        THEME_TILE_WIDTH,
        frame,
        ink,
    )
}

fn named_tile(
    id: SharedString,
    name: &'static str,
    selected: bool,
    width: f32,
    frame: gpui::Div,
    ink: Ink,
) -> gpui::Stateful<gpui::Div> {
    let label = div()
        .w_full()
        .text_center()
        .text_size(px(kit::SIZE_SM))
        .line_height(px(kit::LINE_SM))
        .truncate()
        .font_weight(if selected {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(if selected { ink.primary } else { ink.secondary })
        .child(name);
    div()
        .id(id)
        .flex_none()
        .w(px(width))
        .flex()
        .flex_col()
        .gap(px(THEME_TILE_NAME_GAP))
        .accessible_control(gpui::accesskit::Role::RadioButton, name)
        .aria_toggled(if selected {
            gpui::accesskit::Toggled::True
        } else {
            gpui::accesskit::Toggled::False
        })
        .child(frame)
        .child(label)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ThemeStripThumb(PaletteAppearance);

struct ThemeStripDragGhost;

impl gpui::Render for ThemeStripDragGhost {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

#[derive(Clone, Copy)]
struct ThemeStripDrag {
    appearance: PaletteAppearance,
    start_mouse_x: gpui::Pixels,
    start_offset_x: gpui::Pixels,
}

struct ThemeStripThumbBox {
    left: f32,
    width: f32,
}

#[derive(Default)]
pub(crate) struct ThemeStrips {
    light: gpui::ScrollHandle,
    dark: gpui::ScrollHandle,
    light_glide: StripGlide,
    dark_glide: StripGlide,
    drag: Option<ThemeStripDrag>,
}

impl ThemeStrips {
    fn handle(&self, appearance: PaletteAppearance) -> &gpui::ScrollHandle {
        match appearance {
            PaletteAppearance::Light => &self.light,
            PaletteAppearance::Dark => &self.dark,
        }
    }

    fn glide(&self, appearance: PaletteAppearance) -> &StripGlide {
        match appearance {
            PaletteAppearance::Light => &self.light_glide,
            PaletteAppearance::Dark => &self.dark_glide,
        }
    }

    fn thumb(&self, appearance: PaletteAppearance) -> Option<ThemeStripThumbBox> {
        let handle = self.handle(appearance);
        let metrics = crate::widgets::scrollbar::metrics_from(
            strip_track_width(handle),
            f32::from(handle.max_offset().x),
            f32::from(handle.offset().x),
        )?;
        Some(ThemeStripThumbBox {
            left: metrics.thumb_top,
            width: metrics.thumb_h,
        })
    }

    fn begin_drag(&mut self, appearance: PaletteAppearance, mouse_x: gpui::Pixels) {
        self.drag = Some(ThemeStripDrag {
            appearance,
            start_mouse_x: mouse_x,
            start_offset_x: self.handle(appearance).offset().x,
        });
    }

    fn drag_to(
        &mut self,
        appearance: PaletteAppearance,
        mouse_x: gpui::Pixels,
        scale: f32,
    ) -> bool {
        let Some(drag) = self.drag.filter(|drag| drag.appearance == appearance) else {
            return false;
        };
        let handle = self.handle(appearance);
        let Some(thumb) = self.thumb(appearance) else {
            return false;
        };
        let viewport = strip_track_width(handle);
        let max_offset = f32::from(handle.max_offset().x);
        let travel = (viewport - thumb.width).max(1.);
        let moved = f32::from(mouse_x - drag.start_mouse_x);
        let offset = f32::from(drag.start_offset_x) - moved * max_offset / travel;
        place_strip(handle, -offset, scale);
        true
    }
}

fn app_icon_card(
    icon: AppIcon,
    selected: bool,
    scale_factor: f32,
    ui: crate::theme::ColorPalette,
    ink: Ink,
) -> gpui::Stateful<gpui::Div> {
    let name = icon.label();
    let frame = div()
        .debug_selector(move || format!("app-icon-card-{name}"))
        .relative()
        .flex_none()
        .w_full()
        .h(px(APP_ICON_CARD_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .child(tile_plate(
            ink.hover,
            ui.divider_color,
            selected.then_some(ui.accent_color),
        ))
        .child(
            img(crate::app_icon::preview_asset(
                icon,
                APP_ICON_SIZE * scale_factor,
            ))
            .size(px(APP_ICON_SIZE))
            .flex_none(),
        );
    named_tile(
        SharedString::from(format!("app-icon-{name}")),
        name,
        selected,
        APP_ICON_CARD_WIDTH,
        frame,
        ink,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ThemeStripHarness {
        page: gpui::ScrollHandle,
        page_glide: crate::widgets::smooth_scroll::SmoothScroll,
        strip: gpui::ScrollHandle,
        glide: StripGlide,
    }

    impl Render for ThemeStripHarness {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            let ui = crate::theme::active_palette();
            let ink = Ink::of(ui);
            let mut row = div().flex().flex_row().gap(px(THEME_TILE_GAP));
            for (index, palette) in
                crate::theme::palettes_with_appearance(PaletteAppearance::Dark).enumerate()
            {
                row = row.child(theme_tile(*palette, index == 0, ui, ink));
            }
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .id("page")
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .left_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.page)
                        .flex()
                        .flex_col()
                        .child(div().w(px(300.)).flex_none().child(theme_strip_scroller(
                            PaletteAppearance::Dark,
                            &self.strip,
                            &self.glide,
                            row,
                        )))
                        .child(div().h(px(4000.)).flex_none()),
                )
                .child(self.page_glide.wheel_layer(self.page.clone()))
        }
    }

    fn strip_harness(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::ScrollHandle,
        gpui::ScrollHandle,
        StripGlide,
        &mut gpui::VisualTestContext,
    ) {
        let page = gpui::ScrollHandle::new();
        let strip = gpui::ScrollHandle::new();
        let glide = StripGlide::default();
        let (_view, cx) = cx.add_window_view({
            let (page, strip, glide) = (page.clone(), strip.clone(), glide.clone());
            move |_, _| ThemeStripHarness {
                page,
                page_glide: crate::widgets::smooth_scroll::SmoothScroll::named("test-page"),
                strip,
                glide,
            }
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        (page, strip, glide, cx)
    }

    fn notch_over_the_strip(cx: &mut gpui::VisualTestContext, delta: gpui::ScrollDelta) {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(100.), px(30.)),
            delta,
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        });
    }

    #[gpui::test]
    fn the_chosen_theme_wears_a_ring_the_strip_does_not_clip(cx: &mut gpui::TestAppContext) {
        let builds = crate::ui_primitives::squircle::squircle_builds();
        let (_page, strip, _glide, cx) = strip_harness(cx);
        let mut names = crate::theme::palettes_with_appearance(PaletteAppearance::Dark)
            .map(|palette| palette.name);
        let mut card = |name: Option<&str>| {
            let selector = format!("theme-tile-card-{}", name.expect("a dark theme"));
            cx.debug_bounds(Box::leak(selector.into_boxed_str()))
                .expect("the card is painted")
        };
        let (chosen, other) = (card(names.next()), card(names.next()));
        assert_eq!(chosen.size, gpui::size(px(120.), px(72.)));
        let painted = crate::ui_primitives::squircle::squircle_builds_since(builds);
        let ring = chosen.dilate(px(THEME_TILE_RING_OUTSET));
        assert!(painted.contains(&chosen) && painted.contains(&other));
        assert!(painted.contains(&ring), "the chosen card wears its ring");
        assert!(
            !painted.contains(&other.dilate(px(THEME_TILE_RING_OUTSET))),
            "only the chosen card wears a ring"
        );
        let view = strip.bounds();
        assert!(
            ring.left() >= view.left() && ring.top() >= view.top(),
            "the strip leaves room for the ring: {ring:?} in {view:?}"
        );
        assert!(
            ring.right() < other.left(),
            "the ring stays off the next card"
        );
    }

    #[gpui::test]
    fn a_wheel_notch_over_a_theme_strip_glides_it_forty_pixels_and_leaves_the_page(
        cx: &mut gpui::TestAppContext,
    ) {
        let (page, strip, glide, cx) = strip_harness(cx);
        assert!(
            strip.max_offset().x > px(0.),
            "the dark themes overflow a 300 px card, so the strip can scroll"
        );
        notch_over_the_strip(
            cx,
            gpui::ScrollDelta::Lines(gpui::point(0., -THEME_STRIP_LINES_PER_NOTCH)),
        );
        assert_eq!(page.offset().y, px(0.), "the page keeps its place");
        assert!(glide.is_moving(), "the notch starts a glide");
        let first_frame = std::time::Instant::now() + std::time::Duration::from_millis(16);
        assert!(glide.settle_at(&strip, first_frame, 1.));
        let partway = strip_scrolled(&strip);
        assert!(
            partway > 0. && partway < THEME_STRIP_NOTCH,
            "one frame in, the strip is between its start and the notch: {partway}"
        );
        assert!(!glide.settle_at(&strip, first_frame + std::time::Duration::from_secs(1), 1.));
        assert_eq!(strip_scrolled(&strip), THEME_STRIP_NOTCH);
    }

    fn on_whole_device_pixels(strip: &gpui::ScrollHandle, scale: f32) -> bool {
        let device = strip_scrolled(strip) * scale;
        (device - device.round()).abs() < 1e-3
    }

    #[gpui::test]
    fn a_theme_strip_rests_and_glides_on_whole_device_pixels(cx: &mut gpui::TestAppContext) {
        let (_page, strip, glide, cx) = strip_harness(cx);
        let scale = cx.update(|window, _| window.scale_factor());
        notch_over_the_strip(
            cx,
            gpui::ScrollDelta::Pixels(gpui::point(px(-25.4), px(0.))),
        );
        assert!(
            on_whole_device_pixels(&strip, scale),
            "a fractional trackpad delta must not leave the tiles between pixels: {}",
            strip_scrolled(&strip)
        );
        notch_over_the_strip(
            cx,
            gpui::ScrollDelta::Lines(gpui::point(0., -THEME_STRIP_LINES_PER_NOTCH)),
        );
        let frame = std::time::Instant::now() + std::time::Duration::from_millis(13);
        glide.settle_at(&strip, frame, scale);
        assert!(
            on_whole_device_pixels(&strip, scale),
            "a glide frame must land on a whole device pixel: {}",
            strip_scrolled(&strip)
        );
    }

    #[gpui::test]
    fn notches_in_flight_add_up_from_the_target(cx: &mut gpui::TestAppContext) {
        let (_page, strip, glide, cx) = strip_harness(cx);
        for _ in 0..2 {
            notch_over_the_strip(
                cx,
                gpui::ScrollDelta::Lines(gpui::point(0., -THEME_STRIP_LINES_PER_NOTCH)),
            );
        }
        let later = std::time::Instant::now() + std::time::Duration::from_secs(1);
        glide.settle_at(&strip, later, 1.);
        assert_eq!(strip_scrolled(&strip), 2. * THEME_STRIP_NOTCH);
    }

    #[gpui::test]
    fn a_vertical_trackpad_swipe_over_a_theme_strip_scrolls_the_page(
        cx: &mut gpui::TestAppContext,
    ) {
        let (page, strip, glide, cx) = strip_harness(cx);
        notch_over_the_strip(cx, gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-60.))));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert!(!glide.is_moving());
        assert_eq!(strip_scrolled(&strip), 0.);
        assert!(page.offset().y < px(0.), "the page takes a vertical swipe");
    }

    #[gpui::test]
    fn a_sideways_trackpad_swipe_moves_a_theme_strip_at_once(cx: &mut gpui::TestAppContext) {
        let (page, strip, glide, cx) = strip_harness(cx);
        notch_over_the_strip(cx, gpui::ScrollDelta::Pixels(gpui::point(px(-25.), px(0.))));
        assert!(!glide.is_moving(), "a trackpad drives the strip directly");
        assert_eq!(strip_scrolled(&strip), 25.);
        assert_eq!(page.offset().y, px(0.));
    }

    struct AppIconCardsHarness;

    impl Render for AppIconCardsHarness {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            let ui = crate::theme::active_palette();
            div()
                .p(px(20.))
                .flex()
                .flex_row()
                .gap(px(APP_ICON_CARD_GAP))
                .children(
                    AppIcon::ALL.iter().map(|&icon| {
                        app_icon_card(icon, icon == AppIcon::Dusk, 1., ui, Ink::of(ui))
                    }),
                )
        }
    }

    #[gpui::test]
    fn only_the_chosen_app_icon_wears_the_ring_of_a_theme_tile(cx: &mut gpui::TestAppContext) {
        let builds = crate::ui_primitives::squircle::squircle_builds();
        let (_, cx) = cx.add_window_view(|_, _| AppIconCardsHarness);
        cx.run_until_parked();
        let painted = crate::ui_primitives::squircle::squircle_builds_since(builds);
        for (selector, chosen) in [
            ("app-icon-card-Default", false),
            ("app-icon-card-Dawn", false),
            ("app-icon-card-Dusk", true),
            ("app-icon-card-Gleam", false),
        ] {
            let card = cx.debug_bounds(selector).expect("the card is painted");
            assert_eq!(card.size, gpui::size(px(88.), px(64.)));
            assert!(painted.contains(&card), "{selector} is a squircle");
            assert_eq!(
                painted.contains(&card.dilate(px(THEME_TILE_RING_OUTSET))),
                chosen,
                "{selector}"
            );
        }
    }
}
