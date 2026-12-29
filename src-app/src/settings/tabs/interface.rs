use gpui::{
    Context, CursorStyle, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
};
use paneflow_config::schema::InterfaceStyle;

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
        let mut card = SearchCard::new();
        for field in fields {
            card = card.row(
                field.copy,
                self.render_interface_style_select(field, ink, ui, cx),
            );
        }
        let (matched, rows) = card.into_rows();
        Block::new("Style")
            .found(matched)
            .child(kit::section(
                ink,
                "Style",
                None,
                kit::search_group(ink, rows),
            ))
            .finish()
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
}
