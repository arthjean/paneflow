use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::*, px,
};
use serde_json::{Value, json};

use paneflow_config::schema::{CursorShader, CursorShapeConfig, MinimumContrast, TerminalConfig};

use crate::settings::components::{
    deferred_select_menu, select_chevron, select_menu, select_option, select_trigger,
};
use crate::settings::kit::{self, Ink, Text};
use crate::settings::search::{self, Block, SearchCard};
use crate::ui_primitives::AccessibleControlExt;

use crate::{PaneFlowApp, TerminalDropdown};

const ADD_ICON: &str = "icons/settings/add-01.svg";
const REMOVE_ICON: &str = "icons/settings/remove-01.svg";

pub(crate) const CURSOR_STYLES: [CursorShapeConfig; 3] = [
    CursorShapeConfig::Block,
    CursorShapeConfig::Beam,
    CursorShapeConfig::Underline,
];

pub(crate) fn cursor_style_label(shape: CursorShapeConfig) -> &'static str {
    match shape {
        CursorShapeConfig::Vintage => "Vintage",
        CursorShapeConfig::DoubleUnderline => "Double underline",
        CursorShapeConfig::Hollow => "Empty box",
        CursorShapeConfig::Block => "Block",
        CursorShapeConfig::Beam => "Caret",
        CursorShapeConfig::Underline => "Underline",
    }
}

const CURSOR_SHADERS: [(&str, CursorShader); 10] = [
    ("Off", CursorShader::Off),
    ("Warp", CursorShader::Warp),
    ("Sweep", CursorShader::Sweep),
    ("Comet", CursorShader::Comet),
    ("Blaze", CursorShader::Blaze),
    ("Blaze Tapered", CursorShader::BlazeTapered),
    ("Blaze No Trail", CursorShader::BlazeNoTrail),
    ("Rainbow", CursorShader::Rainbow),
    ("Gradient", CursorShader::Gradient),
    ("Frozen", CursorShader::Frozen),
];

const RENDER_OPTIONS: [(&str, &str); 4] = [
    ("Both", "both"),
    ("Bold Only", "bold_only"),
    ("Italic Only", "italic_only"),
    ("Neither", "neither"),
];

pub(crate) const MINIMUM_CONTRAST_STEPS: [(&str, Option<f32>); 6] = [
    ("Auto", None),
    ("Off", Some(0.0)),
    ("45", Some(45.0)),
    ("60", Some(60.0)),
    ("75", Some(75.0)),
    ("90", Some(90.0)),
];

pub(crate) fn minimum_contrast_step(terminal: &TerminalConfig) -> usize {
    match terminal.minimum_contrast() {
        MinimumContrast::Automatic | MinimumContrast::Rejected(_) => 0,
        MinimumContrast::Explicit(lc) => MINIMUM_CONTRAST_STEPS
            .iter()
            .enumerate()
            .skip(1)
            .min_by(|(_, (_, left)), (_, (_, right))| {
                let left = left.map_or(f32::INFINITY, |step| (step - lc).abs());
                let right = right.map_or(f32::INFINITY, |step| (step - lc).abs());
                left.total_cmp(&right)
            })
            .map_or(0, |(index, _)| index),
    }
}

pub(crate) fn minimum_contrast_setting(step: usize) -> Value {
    MINIMUM_CONTRAST_STEPS
        .get(step)
        .and_then(|(_, lc)| *lc)
        .map_or(Value::Null, |lc| json!(lc))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FontPick<'a> {
    Default,
    Named(&'a str),
}

pub(crate) struct FontMatches<'a> {
    pub(crate) default_label: String,
    pub(crate) default_matches: bool,
    pub(crate) names: Vec<&'a str>,
}

impl<'a> FontMatches<'a> {
    pub(crate) fn new(names: &'a [String], default_font: &str, search: &str) -> Self {
        let search = search.to_lowercase();
        let default_label = format!("PaneFlow default - {default_font}");
        let default_matches = search.is_empty() || default_label.to_lowercase().contains(&search);
        let names = names
            .iter()
            .map(String::as_str)
            .filter(|name| {
                *name != default_font
                    && (search.is_empty() || name.to_lowercase().contains(&search))
            })
            .collect();
        Self {
            default_label,
            default_matches,
            names,
        }
    }

    pub(crate) fn first(&self) -> Option<FontPick<'a>> {
        if self.default_matches {
            Some(FontPick::Default)
        } else {
            self.names.first().map(|name| FontPick::Named(name))
        }
    }
}

pub(crate) fn font_search_accepts(key_char: &str) -> bool {
    !key_char.is_empty() && !key_char.chars().any(char::is_control)
}

impl PaneFlowApp {
    pub(crate) fn render_terminal_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let config = &self.cached_config;
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let terminal = config.terminal.clone().unwrap_or_default();

        let shape = terminal.cursor_shape.unwrap_or_default();
        let integrated_glyphs = terminal.resolved_integrated_glyphs();
        let color_emoji = terminal.resolved_color_emoji();
        let scrollbar = terminal.resolved_scrollbar_visible();
        let current_font =
            crate::terminal::element::resolve_font_family(config.font_family.as_deref());
        let weight = crate::terminal::element::configured_weight(config.font_weight.as_deref()).0;
        let size = config
            .font_size
            .unwrap_or(crate::terminal::element::DEFAULT_FONT_SIZE);
        let height = config
            .line_height
            .unwrap_or(crate::terminal::element::DEFAULT_LINE_HEIGHT);
        let faces = crate::fonts::faces(&current_font);
        let selected = closest_face(faces, config.font_style.as_deref(), weight as u16);
        let mode = config.render_bold_and_italic.as_deref().unwrap_or("both");
        let shape_label = cursor_style_label(shape);
        let shape_opts = CURSOR_STYLES
            .into_iter()
            .map(|value| {
                (
                    cursor_style_label(value).to_string(),
                    json!(value),
                    value == shape,
                )
            })
            .collect();
        let shader = terminal.resolved_cursor_shader();
        let shader_label = CURSOR_SHADERS
            .iter()
            .find_map(|(label, value)| (*value == shader).then_some(*label))
            .unwrap_or("Off");
        let shader_options = CURSOR_SHADERS
            .iter()
            .map(|(label, value)| (label.to_string(), json!(value), *value == shader))
            .collect();
        let mut font_card = SearchCard::new()
            .row(
                &search::FONT_FAMILY,
                self.terminal_font_family_row(current_font, ink, ui, cx),
            )
            .row(
                &search::SHOW_ALL,
                self.terminal_toggle_row(
                    "show-all-fonts",
                    &search::SHOW_ALL,
                    config.font_show_all.unwrap_or(false),
                    "font_show_all",
                    ink,
                    cx,
                ),
            );
        if faces.len() >= 2
            && let Some(face) = selected
        {
            font_card = font_card.row(
                &search::FONT_STYLE,
                self.terminal_enum_row(
                    TerminalDropdown::FontStyle,
                    &search::FONT_STYLE,
                    face.name.clone(),
                    faces
                        .iter()
                        .map(|f| (f.name.clone(), json!(f.name), f == face))
                        .collect(),
                    "font_style",
                    false,
                    ink,
                    ui,
                    cx,
                ),
            );
        }
        let font_card = font_card
            .row(&search::FONT_SIZE, self.size_row(size, ink, cx))
            .row(
                &search::FONT_WEIGHT,
                self.slider_row(Slider::Weight, weight, ink, cx),
            )
            .row(
                &search::LINE_HEIGHT,
                self.slider_row(Slider::Height, height, ink, cx),
            )
            .row(
                &search::RENDER_STYLES,
                self.terminal_enum_row(
                    TerminalDropdown::RenderStyles,
                    &search::RENDER_STYLES,
                    RENDER_OPTIONS
                        .iter()
                        .find(|(_, k)| *k == mode)
                        .map_or("Both", |(s, _)| s)
                        .to_string(),
                    RENDER_OPTIONS
                        .iter()
                        .map(|(s, k)| (s.to_string(), json!(k), *k == mode))
                        .collect(),
                    "render_bold_and_italic",
                    false,
                    ink,
                    ui,
                    cx,
                ),
            )
            .row(
                &search::FORCE_STYLES,
                self.terminal_toggle_row(
                    "force-styles",
                    &search::FORCE_STYLES,
                    config.force_bold_and_italic_styles.unwrap_or(true),
                    "force_bold_and_italic_styles",
                    ink,
                    cx,
                ),
            );

        let cursor_card = SearchCard::new()
            .row(
                &search::CURSOR_SHAPE,
                self.terminal_enum_row(
                    TerminalDropdown::CursorShape,
                    &search::CURSOR_SHAPE,
                    shape_label.to_string(),
                    shape_opts,
                    "cursor_shape",
                    true,
                    ink,
                    ui,
                    cx,
                ),
            )
            .row(
                &search::SMOOTH_CURSOR_MOVEMENT,
                self.terminal_toggle_row(
                    "term-smooth-cursor-movement",
                    &search::SMOOTH_CURSOR_MOVEMENT,
                    terminal.resolved_smooth_cursor_movement(),
                    "smooth_cursor_movement",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::CURSOR_ROUNDED,
                self.terminal_toggle_row(
                    "term-cursor-rounded",
                    &search::CURSOR_ROUNDED,
                    terminal.resolved_cursor_rounded(),
                    "cursor_rounded",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::CURSOR_SHADER,
                self.terminal_enum_row(
                    TerminalDropdown::CursorShader,
                    &search::CURSOR_SHADER,
                    shader_label.to_string(),
                    shader_options,
                    "cursor_shader",
                    true,
                    ink,
                    ui,
                    cx,
                ),
            );

        let rendering_card = SearchCard::new()
            .row(
                &search::INTEGRATED_GLYPHS,
                self.terminal_toggle_row(
                    "term-integrated-glyphs",
                    &search::INTEGRATED_GLYPHS,
                    integrated_glyphs,
                    "integrated_glyphs",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::COLOR_EMOJI,
                self.terminal_toggle_row(
                    "term-color-emoji",
                    &search::COLOR_EMOJI,
                    color_emoji,
                    "color_emoji",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::SCROLLBAR,
                self.terminal_toggle_row(
                    "term-scrollbar",
                    &search::SCROLLBAR,
                    scrollbar,
                    "scrollbar",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::MINIMUM_CONTRAST,
                self.terminal_minimum_contrast_row(minimum_contrast_step(&terminal), ink, cx),
            );

        let mut first = true;
        div()
            .flex()
            .flex_col()
            .child(terminal_section(
                "Typography",
                font_card,
                kit::section_gap(&mut first),
                ink,
            ))
            .child(terminal_section(
                "Cursor",
                cursor_card,
                kit::section_gap(&mut first),
                ink,
            ))
            .child(terminal_section(
                "Rendering",
                rendering_card,
                kit::section_gap(&mut first),
                ink,
            ))
    }

    pub(crate) fn terminal_font_names(&self) -> Vec<String> {
        if self.cached_config.font_show_all.unwrap_or(false) {
            crate::fonts::families().cloned().collect()
        } else {
            self.mono_font_names.clone()
        }
    }

    fn terminal_font_family_row(
        &self,
        current_font: String,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let default_font = crate::terminal::element::resolve_font_family(None);
        let trigger_label = if self.font_dropdown_open {
            if self.font_search.is_empty() {
                "Search fonts…".to_string()
            } else {
                format!("{}|", self.font_search)
            }
        } else {
            current_font.clone()
        };
        let trigger_label_color = if self.font_dropdown_open && self.font_search.is_empty() {
            ink.tertiary
        } else {
            ink.primary
        };

        let font_open = self.font_dropdown_open;
        let mut trigger = select_trigger(
            "terminal-font-family-trigger",
            search::FONT_FAMILY.title,
            font_open,
            ui,
        )
        .on_press(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.terminal_dropdown = None;
            this.font_dropdown_open = !font_open;
            this.font_search.clear();
            if this.font_dropdown_open && this.mono_font_names.is_empty() {
                cx.spawn(async move |this, cx| {
                    let fonts = smol::unblock(crate::fonts::load_mono_fonts).await;
                    let _ = this.update(cx, |this, cx| {
                        this.mono_font_names = fonts;
                        cx.notify();
                    });
                })
                .detach();
            }
            this.settings_focus.focus(window, cx);
            cx.notify();
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(kit::SIZE_SM))
                .text_color(trigger_label_color)
                .truncate()
                .child(trigger_label),
        )
        .child(select_chevron(ui));

        if self.font_dropdown_open {
            let names = self.terminal_font_names();
            let FontMatches {
                default_label,
                default_matches,
                names: filtered,
            } = FontMatches::new(&names, &default_font, &self.font_search);

            let mut menu = select_menu("terminal-font-dropdown", ui).on_mouse_down_out(
                cx.listener(|this, _, _w, cx| {
                    if this.font_dropdown_open {
                        this.font_dropdown_open = false;
                        this.font_search.clear();
                        cx.notify();
                    }
                }),
            );

            if default_matches {
                menu = menu.option(
                    select_option(
                        ("terminal-font-default", 0usize),
                        default_label.clone(),
                        current_font == default_font,
                        ui,
                    )
                    .cursor(CursorStyle::Arrow)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ink.primary)
                            .child(default_label),
                    ),
                    cx.listener(|this, _: &(), _w, cx| {
                        this.font_dropdown_open = false;
                        this.font_search.clear();
                        this.persist_setting(false, "font_family", Value::Null, cx);
                    }),
                );
            }

            for (i, name) in filtered.iter().enumerate() {
                let name_owned = (*name).to_string();
                let is_current = *name == current_font;
                menu = menu.option(
                    select_option(("terminal-font", i), name.to_string(), is_current, ui)
                        .cursor(CursorStyle::Arrow)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(ink.primary)
                                .child(name.to_string()),
                        ),
                    cx.listener(move |this, _: &(), _w, cx| {
                        this.font_dropdown_open = false;
                        this.font_search.clear();
                        this.persist_setting(
                            false,
                            "font_family",
                            Value::String(name_owned.clone()),
                            cx,
                        );
                    }),
                );
            }

            if !default_matches && filtered.is_empty() {
                menu = menu.child(
                    div()
                        .px(px(8.))
                        .py(px(8.))
                        .text_size(px(kit::SIZE_SM))
                        .text_color(ink.tertiary)
                        .child("No matching fonts"),
                );
            }

            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(search::FONT_FAMILY.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn terminal_enum_row(
        &self,
        which: TerminalDropdown,
        copy: &search::SettingCopy,
        current_label: String,
        options: Vec<(String, Value, bool)>,
        config_key: &'static str,
        nested: bool,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.terminal_dropdown == Some(which);

        let mut trigger = select_trigger(
            SharedString::from(format!("term-dd-{config_key}")),
            copy.title,
            is_open,
            ui,
        )
        .on_press(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.font_dropdown_open = false;
            this.font_search.clear();
            this.terminal_dropdown = if is_open { None } else { Some(which) };
            this.settings_focus.focus(window, cx);
            cx.notify();
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(kit::SIZE_SM))
                .text_color(ink.primary)
                .truncate()
                .child(current_label),
        )
        .child(select_chevron(ui));

        if is_open {
            let mut menu =
                select_menu(SharedString::from(format!("term-dd-list-{config_key}")), ui)
                    .on_mouse_down_out(cx.listener(move |this, _, _w, cx| {
                        if this.terminal_dropdown == Some(which) {
                            this.terminal_dropdown = None;
                            cx.notify();
                        }
                    }));
            for (i, (label, value, selected)) in options.into_iter().enumerate() {
                let item = select_option((config_key, i), label.clone(), selected, ui)
                    .cursor(CursorStyle::Arrow)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ink.primary)
                            .child(label),
                    );
                menu = menu.option(
                    item,
                    cx.listener(move |this, _: &(), _w, cx| {
                        this.terminal_dropdown = None;
                        if which == TerminalDropdown::FontStyle
                            && let Some(face) =
                                crate::fonts::faces(&crate::terminal::element::resolve_font_family(
                                    this.cached_config.font_family.as_deref(),
                                ))
                                .iter()
                                .find(|f| Some(f.name.as_str()) == value.as_str())
                        {
                            this.persist_setting(
                                false,
                                "font_weight",
                                json!(rounded_weight(face.weight).to_string()),
                                cx,
                            );
                        }
                        this.persist_setting(nested, config_key, value.clone(), cx);
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(copy.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    fn terminal_toggle_row(
        &self,
        id: &'static str,
        copy: &'static search::SettingCopy,
        current: bool,
        config_key: &'static str,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let nested = !matches!(config_key, "font_show_all" | "force_bold_and_italic_styles");
        kit::row(
            ink,
            None,
            Text::new(copy.title),
            Some(
                kit::switch(id, copy.title, current, ink)
                    .on_activate(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.persist_setting(nested, config_key, Value::Bool(!current), cx);
                    }))
                    .into_any_element(),
            ),
        )
        .into_any_element()
    }

    fn size_row(&self, size: f32, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let button = |increase: bool| {
            let (id, label, icon, delta, enabled) = if increase {
                (
                    "term-font-size-inc",
                    "Increase font size",
                    ADD_ICON,
                    1.,
                    size < 255.,
                )
            } else {
                (
                    "term-font-size-dec",
                    "Decrease font size",
                    REMOVE_ICON,
                    -1.,
                    size > 1.,
                )
            };
            kit::step_button(id, label, icon, enabled, ink).when(enabled, |button| {
                button.on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.font_size_input.clear();
                    this.persist_setting(
                        false,
                        "font_size",
                        json!((size + delta).clamp(1., 255.)),
                        cx,
                    );
                }))
            })
        };
        let control = kit::stepper(ink, format!("{size}"), button(false), button(true))
            .id("term-font-size")
            .accessible_control(gpui::accesskit::Role::SpinButton, "Font size")
            .focusable()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, _| this.font_size_input.clear()),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.font_size_input.clear()))
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    if key == "enter" || key == "escape" {
                        this.font_size_input.clear();
                        this.settings_focus.focus(window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if !key.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                        this.font_size_input.clear();
                    }
                    let value = match key {
                        "up" => size + 1.,
                        "down" => size - 1.,
                        "backspace" => (size / 10.).floor(),
                        k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => {
                            this.font_size_input.push_str(k);
                            let number = this.font_size_input.parse::<u16>().unwrap_or(256);
                            if number > 255 || this.font_size_input.len() > 3 {
                                this.font_size_input = k.to_owned();
                                f32::from(k.as_bytes()[0] - b'0')
                            } else {
                                f32::from(number)
                            }
                        }
                        _ => return,
                    };
                    cx.stop_propagation();
                    this.persist_setting(false, "font_size", json!(value.clamp(1., 255.)), cx);
                }),
            );
        typography_row(ink, search::FONT_SIZE.title, control)
    }

    fn set_slider(&mut self, slider: Slider, index: f32, cx: &mut Context<Self>) {
        let index = index.round().clamp(0., slider.steps());
        match slider {
            Slider::Height => {
                let value = (75. + index * 5.) / 100.;
                if self.cached_config.line_height != Some(value) {
                    self.persist_setting(false, "line_height", json!(value), cx);
                }
            }
            Slider::Weight => {
                let weight = 100 + index as u16 * 50;
                let cfg = &self.cached_config;
                if crate::terminal::element::configured_weight(cfg.font_weight.as_deref()).0
                    == f32::from(weight)
                {
                    return;
                }
                let family =
                    crate::terminal::element::resolve_font_family(cfg.font_family.as_deref());
                if let Some(face) = closest_face(
                    crate::fonts::faces(&family),
                    cfg.font_style.as_deref(),
                    weight,
                ) && Some(&face.name) != cfg.font_style.as_ref()
                {
                    self.persist_setting(false, "font_style", json!(face.name), cx);
                }
                self.persist_setting(false, "font_weight", json!(weight.to_string()), cx);
            }
        }
    }

    fn slider_row(
        &self,
        slider: Slider,
        value: f32,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, title, label, index) = match slider {
            Slider::Weight => (
                "font-weight",
                search::FONT_WEIGHT.title,
                format!("{value:.0}"),
                (value - 100.) / 50.,
            ),
            Slider::Height => (
                "line-height",
                search::LINE_HEIGHT.title,
                format!("{value:.2}"),
                (value * 100. - 75.) / 5.,
            ),
        };
        let left = std::rc::Rc::new(std::cell::Cell::new(px(0.)));
        let origin = left.clone();
        let offset = (index / slider.steps()).clamp(0., 1.) * 96.;
        let track = div()
            .id(id)
            .accessible_control(gpui::accesskit::Role::Slider, title)
            .focusable()
            .relative()
            .w(px(108.))
            .h(px(24.))
            .child(
                gpui::canvas(
                    move |bounds, _, _| origin.set(bounds.origin.x),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    this.set_slider(slider, slider.at(f32::from(e.position.x - left.get())), cx);
                }),
            )
            .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                let next = match e.keystroke.key.as_str() {
                    "left" | "down" => index - 1.,
                    "right" | "up" => index + 1.,
                    "home" => 0.,
                    "end" => slider.steps(),
                    _ => return,
                };
                cx.stop_propagation();
                this.set_slider(slider, next, cx);
            }))
            .on_drag(slider, |_, _, _, cx| cx.new(|_| SliderGhost))
            .on_drag_move::<Slider>(cx.listener(
                move |this, e: &gpui::DragMoveEvent<Slider>, _, cx| {
                    if *e.drag(cx) == slider {
                        this.set_slider(
                            slider,
                            slider.at(f32::from(e.event.position.x - e.bounds.origin.x)),
                            cx,
                        );
                    }
                },
            ))
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(ink.tertiary)
                    .child(
                        div()
                            .h_full()
                            .w(px(offset + 6.))
                            .rounded_full()
                            .bg(ink.accent),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(6.))
                    .left(px(offset))
                    .size(px(12.))
                    .rounded_full()
                    .bg(ink.primary),
            );
        typography_row(
            ink,
            title,
            div()
                .flex()
                .items_center()
                .h(px(28.))
                .px(px(10.))
                .gap(px(kit::METER_GAP))
                .text_size(px(kit::SIZE_SM))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(ink.primary)
                .child(label)
                .child(track),
        )
    }

    fn terminal_minimum_contrast_row(
        &self,
        step: usize,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let last = MINIMUM_CONTRAST_STEPS.len() - 1;
        let can_decrease = step > 0;
        let can_increase = step < last;
        let label = MINIMUM_CONTRAST_STEPS
            .get(step)
            .map_or_else(String::new, |(label, _)| (*label).to_string());
        let previous = minimum_contrast_setting(step.saturating_sub(1));
        let next = minimum_contrast_setting((step + 1).min(last));
        let decrease = kit::step_button(
            "term-minimum-contrast-dec",
            "Lower the minimum contrast",
            REMOVE_ICON,
            can_decrease,
            ink,
        )
        .when(can_decrease, |button| {
            button.on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.persist_setting(true, "minimum_contrast", previous.clone(), cx);
            }))
        });
        let increase = kit::step_button(
            "term-minimum-contrast-inc",
            "Raise the minimum contrast",
            ADD_ICON,
            can_increase,
            ink,
        )
        .when(can_increase, |button| {
            button.on_activate(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.persist_setting(true, "minimum_contrast", next.clone(), cx);
            }))
        });
        kit::row(
            ink,
            None,
            Text::new(search::MINIMUM_CONTRAST.title),
            Some(kit::stepper(ink, label, decrease, increase).into_any_element()),
        )
        .into_any_element()
    }
}

fn typography_row(ink: Ink, title: &'static str, control: impl IntoElement) -> AnyElement {
    kit::row(
        ink,
        None,
        Text::new(title),
        Some(control.into_any_element()),
    )
    .into_any_element()
}

fn rounded_weight(weight: u16) -> u16 {
    ((weight.clamp(100, 900) + 25) / 50) * 50
}

fn closest_face<'a>(
    faces: &'a [crate::fonts::Face],
    name: Option<&str>,
    weight: u16,
) -> Option<&'a crate::fonts::Face> {
    let current = faces.iter().find(|f| Some(f.name.as_str()) == name);
    if current.is_some_and(|f| f.weight.abs_diff(weight) <= 25) {
        return current;
    }
    let italic = current.is_some_and(|f| f.italic);
    faces
        .iter()
        .min_by_key(|f| (f.italic != italic, f.weight.abs_diff(weight)))
}

#[derive(Clone, Copy, PartialEq)]
enum Slider {
    Weight,
    Height,
}
impl Slider {
    fn steps(self) -> f32 {
        match self {
            Self::Weight => 16.,
            Self::Height => 25.,
        }
    }
    fn at(self, x: f32) -> f32 {
        ((x - 6.) / 96.).clamp(0., 1.) * self.steps()
    }
}
struct SliderGhost;
impl gpui::Render for SliderGhost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn terminal_section(title: &'static str, card: SearchCard, top_gap: f32, ink: Ink) -> AnyElement {
    let (matched, rows) = card.into_rows();
    Block::new(title)
        .top_gap(top_gap)
        .found(matched)
        .child(kit::section(ink, title, None, kit::search_group(ink, rows)))
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_style_choices_round_trip_through_terminal_config() {
        assert_eq!(cursor_style_label(CursorShapeConfig::default()), "Block");
        for (shape, (expected, key)) in CURSOR_STYLES.into_iter().zip([
            ("Block", "block"),
            ("Caret", "beam"),
            ("Underline", "underline"),
        ]) {
            let label = cursor_style_label(shape);
            assert_eq!(label, expected);
            assert_eq!(serde_json::to_value(shape).unwrap(), key);
            let config: TerminalConfig =
                serde_json::from_value(json!({"cursor_shape": key})).unwrap();
            assert_eq!(cursor_style_label(config.cursor_shape.unwrap()), label);
        }
        assert_eq!(cursor_style_label(CursorShapeConfig::Hollow), "Empty box");
    }

    #[test]
    fn typography_resolves_steps_and_preserves_italic() {
        use crate::fonts::Face;
        let faces = [
            Face {
                italic: false,
                weight: 400,
                name: "Regular".into(),
            },
            Face {
                italic: true,
                weight: 400,
                name: "Italic".into(),
            },
            Face {
                italic: true,
                weight: 700,
                name: "Bold Italic".into(),
            },
        ];
        assert_eq!(closest_face(&faces, Some("Italic"), 700), Some(&faces[2]));
        assert_eq!(closest_face(&faces, None, 400), Some(&faces[0]));
        assert_eq!(rounded_weight(375), 400);
        assert_eq!(Slider::Weight.at(42.), 6.);
        assert_eq!(Slider::Height.at(108.), 25.);
        assert_eq!(Slider::Height.at(-1.), 0.);
    }

    #[test]
    fn font_search_ignores_the_newline_and_tab_macos_sends() {
        assert!(!font_search_accepts("\n"));
        assert!(!font_search_accepts("\r"));
        assert!(!font_search_accepts("\t"));
        assert!(!font_search_accepts(""));
        assert!(font_search_accepts("J"));
        assert!(font_search_accepts(" "));
    }

    #[test]
    fn enter_picks_the_first_font_the_filter_shows() {
        let names = vec![
            "Fira Code".to_string(),
            "JetBrains Mono".to_string(),
            "JuliaMono".to_string(),
        ];
        let matches = FontMatches::new(&names, "JetBrains Mono", "");
        assert_eq!(matches.first(), Some(FontPick::Default));
        assert_eq!(matches.names, ["Fira Code", "JuliaMono"]);

        let matches = FontMatches::new(&names, "JetBrains Mono", "ju");
        assert_eq!(matches.first(), Some(FontPick::Named("JuliaMono")));

        let matches = FontMatches::new(&names, "JetBrains Mono", "jetbrains");
        assert_eq!(matches.first(), Some(FontPick::Default));

        let matches = FontMatches::new(&names, "JetBrains Mono", "zzz");
        assert_eq!(matches.first(), None);
    }

    fn with_contrast(minimum_contrast: Option<f32>) -> TerminalConfig {
        TerminalConfig {
            minimum_contrast,
            ..TerminalConfig::default()
        }
    }

    #[test]
    fn the_ladder_starts_on_auto_when_the_key_is_unset_or_unusable() {
        assert_eq!(minimum_contrast_step(&with_contrast(None)), 0);
        assert_eq!(minimum_contrast_step(&with_contrast(Some(f32::NAN))), 0);
        assert_eq!(minimum_contrast_step(&with_contrast(Some(-5.0))), 0);
        assert_eq!(minimum_contrast_setting(0), Value::Null);
    }

    #[test]
    fn an_explicit_value_lands_on_the_nearest_step_without_rewriting_it() {
        assert_eq!(minimum_contrast_step(&with_contrast(Some(0.0))), 1);
        assert_eq!(minimum_contrast_step(&with_contrast(Some(72.5))), 4);
        assert_eq!(MINIMUM_CONTRAST_STEPS[4].0, "75");
        assert_eq!(minimum_contrast_step(&with_contrast(Some(60.0))), 3);
        assert_eq!(minimum_contrast_step(&with_contrast(Some(120.0))), 5);
        assert_eq!(with_contrast(Some(72.5)).minimum_contrast().lc(), 72.5);
    }

    #[test]
    fn every_step_persists_the_value_the_row_advertises() {
        let persisted: Vec<Value> = (0..MINIMUM_CONTRAST_STEPS.len())
            .map(minimum_contrast_setting)
            .collect();
        assert_eq!(
            persisted,
            vec![
                Value::Null,
                json!(0.0),
                json!(45.0),
                json!(60.0),
                json!(75.0),
                json!(90.0)
            ]
        );
        for (index, value) in persisted.iter().enumerate() {
            let config: TerminalConfig = serde_json::from_value(json!({
                "minimum_contrast": value.clone(),
            }))
            .expect("terminal config round trip");
            assert_eq!(minimum_contrast_step(&config), index);
        }
    }

    #[test]
    fn turning_the_correction_off_resolves_to_zero_while_auto_resolves_to_sixty() {
        let off: TerminalConfig =
            serde_json::from_value(json!({ "minimum_contrast": minimum_contrast_setting(1) }))
                .expect("terminal config round trip");
        assert_eq!(off.resolved_minimum_contrast(), 0.0);
        assert_eq!(
            with_contrast(None).resolved_minimum_contrast(),
            TerminalConfig::DEFAULT_MINIMUM_CONTRAST
        );
    }
}
