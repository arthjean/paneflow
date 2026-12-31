use gpui::{
    Context, CursorStyle, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
};
use paneflow_config::schema::{BackgroundStyle, InterfaceStyle, SidebarLoader, TabPlacement};

use crate::app::sidebar::loader::{LoaderLook, LoaderPreview};
use crate::settings::components::{
    deferred_select_menu, select_chevron, select_menu, select_option, select_trigger,
};
use crate::settings::kit::{self, Ink, Text};
use crate::settings::search::{self, Block, SearchCard, SettingCopy};
use crate::ui_primitives::AccessibleControlExt;
use crate::{GeneralDropdown, PaneFlowApp};

#[derive(Clone, Copy)]
struct StyleField {
    dropdown: GeneralDropdown,
    key: &'static str,
    copy: &'static SettingCopy,
    current: Option<InterfaceStyle>,
}

impl PaneFlowApp {
    pub(crate) fn render_interface_content(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let fields = [
            StyleField {
                dropdown: GeneralDropdown::InterfaceStyle,
                key: "interface_style",
                copy: &search::INTERFACE_STYLE,
                current: Some(self.cached_config.resolved_interface_style()),
            },
            StyleField {
                dropdown: GeneralDropdown::SidebarTabStyle,
                key: "sidebar_tab_style",
                copy: &search::SIDEBAR_TABS,
                current: self.cached_config.sidebar_tab_style,
            },
            StyleField {
                dropdown: GeneralDropdown::ActivityTabStyle,
                key: "activity_tab_style",
                copy: &search::ACTIVITY_TABS,
                current: self.cached_config.activity_tab_style,
            },
        ];
        let mut card = SearchCard::in_section("Style");
        for field in fields {
            card = card.row(
                field.copy,
                self.render_interface_style_select(field, ink, ui, cx),
            );
        }
        let (style_matched, style_rows) = card.into_rows();
        let (tabs_matched, tabs_rows) = SearchCard::in_section("Tabs")
            .row(
                &search::TAB_PLACEMENT,
                self.render_tab_placement_select(ink, ui, cx),
            )
            .into_rows();
        let loader = LoaderLook::of(&self.cached_config);
        let (loader_matched, loader_rows) = SearchCard::in_section("Sidebar loader")
            .row(
                &search::SIDEBAR_LOADER,
                self.render_sidebar_loader_select(loader.style, ink, ui, cx),
            )
            .row(
                &search::SIDEBAR_LOADER_TINT,
                self.appearance_toggle_row(
                    "sidebar-loader-tint-toggle",
                    &search::SIDEBAR_LOADER_TINT,
                    loader.tinted,
                    "sidebar_loader_tint",
                    ink,
                    cx,
                ),
            )
            .into_rows();
        let (background_matched, background_rows) = SearchCard::in_section("Background")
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
        let (preferences_matched, preferences_rows) = SearchCard::in_section("Preferences")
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
            .into_rows();

        let mut first = true;
        let mut section = |title: &'static str, matched, rows| {
            Block::new(title)
                .top_gap(kit::section_gap(&mut first))
                .found(matched)
                .child(kit::section(ink, title, None, kit::search_group(ink, rows)))
                .finish()
        };
        div()
            .flex()
            .flex_col()
            .child(section("Style", style_matched, style_rows))
            .child(section("Tabs", tabs_matched, tabs_rows))
            .child(section("Sidebar loader", loader_matched, loader_rows))
            .child(section("Background", background_matched, background_rows))
            .child(section(
                "Preferences",
                preferences_matched,
                preferences_rows,
            ))
            .into_any_element()
    }

    fn render_interface_style_select(
        &self,
        field: StyleField,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let StyleField {
            dropdown,
            key,
            copy,
            current,
        } = field;
        let is_open = self.general_dropdown == Some(dropdown);
        let label =
            |style: Option<InterfaceStyle>| style.map_or("Follow interface", InterfaceStyle::label);
        let mut trigger = select_trigger(key, copy.title, is_open, ui)
            .on_press(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.general_dropdown = if is_open { None } else { Some(dropdown) };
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
                    .child(label(current)),
            )
            .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu(SharedString::from(format!("{key}-list")), ui)
                .on_mouse_down_out(cx.listener(move |this, _, _w, cx| {
                    if this.general_dropdown == Some(dropdown) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                }));
            let inherit = (dropdown != GeneralDropdown::InterfaceStyle).then_some(None);
            let options = inherit
                .into_iter()
                .chain(InterfaceStyle::ALL.iter().copied().map(Some));
            for (idx, style) in options.enumerate() {
                menu = menu.option(
                    select_option((key, idx), label(style), current == style, ui)
                        .cursor(CursorStyle::Arrow)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(ui.text_color)
                                .child(label(style)),
                        ),
                    cx.listener(move |this, _: &(), _window, cx| {
                        this.general_dropdown = None;
                        this.persist_setting_or_revert(false, key, serde_json::json!(style), cx);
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

    fn render_tab_placement_select(
        &self,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        const DROPDOWN: GeneralDropdown = GeneralDropdown::TabPlacement;
        let current = self.cached_config.resolved_tab_placement();
        let is_open = self.general_dropdown == Some(DROPDOWN);
        let title = search::TAB_PLACEMENT.title;
        let mut trigger = select_trigger("tab-placement", title, is_open, ui)
            .on_press(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.general_dropdown = (!is_open).then_some(DROPDOWN);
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
            let mut menu = select_menu("tab-placement-list", ui).on_mouse_down_out(cx.listener(
                |this, _, _w, cx| {
                    if this.general_dropdown == Some(DROPDOWN) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                },
            ));
            for (idx, &placement) in TabPlacement::ALL.iter().enumerate() {
                let label = placement.label();
                menu = menu.option(
                    select_option(("tab-placement", idx), label, current == placement, ui)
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
                        this.persist_setting_or_revert(
                            false,
                            "tab_placement",
                            serde_json::json!(placement),
                            cx,
                        );
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }
        kit::row(
            ink,
            None,
            Text::new(title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    fn render_sidebar_loader_select(
        &self,
        current: SidebarLoader,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        const DROPDOWN: GeneralDropdown = GeneralDropdown::SidebarLoader;
        let is_open = self.general_dropdown == Some(DROPDOWN);
        let label = |loader: SidebarLoader| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(ui.text_color)
                .child(loader.label())
        };
        let mut trigger = select_trigger(
            "sidebar-loader-select",
            search::SIDEBAR_LOADER.title,
            is_open,
            ui,
        )
        .on_press(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.general_dropdown = (!is_open).then_some(DROPDOWN);
            this.settings_focus.focus(window, cx);
            cx.notify();
        }))
        .child(LoaderPreview::new(
            "sidebar-loader-current",
            current,
            ui.text_color,
        ))
        .child(label(current).text_size(crate::ui_primitives::BODY))
        .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu("sidebar-loader-list", ui).on_mouse_down_out(cx.listener(
                |this, _, _w, cx| {
                    if this.general_dropdown == Some(DROPDOWN) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                },
            ));
            for (idx, &loader) in SidebarLoader::ALL.iter().enumerate() {
                menu = menu.option(
                    select_option(
                        ("sidebar-loader", idx),
                        loader.label(),
                        current == loader,
                        ui,
                    )
                    .cursor(CursorStyle::Arrow)
                    .child(LoaderPreview::new(
                        ("sidebar-loader-preview", idx),
                        loader,
                        ui.text_color,
                    ))
                    .child(label(loader)),
                    cx.listener(move |this, _: &(), _window, cx| {
                        this.general_dropdown = None;
                        this.persist_setting_or_revert(
                            false,
                            "sidebar_loader",
                            serde_json::json!(loader),
                            cx,
                        );
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(search::SIDEBAR_LOADER.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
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
