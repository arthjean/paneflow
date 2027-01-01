use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, IntoElement, ParentElement, SharedString, Styled,
    Window, div, prelude::*, px,
};
use paneflow_config::schema::{OnQuit, TaskbarCorner};
use serde_json::Value;

use crate::GeneralDropdown;
use crate::PaneFlowApp;
use crate::settings::components::{
    Logo, deferred_select_menu, render_logo, select_chevron, select_menu, select_option,
    select_trigger,
};
use crate::settings::kit::{self, Ink, Text};
use crate::settings::search::{self, Block, SearchCard};
use crate::ui_primitives::AccessibleControlExt;

type SelectOption = (String, Option<Logo>, Value, bool);

const OPTION_LOGO_SIZE: f32 = 14.;

#[derive(Debug, PartialEq, Eq)]
enum OptionLead {
    Logo(Logo),
    Blank,
    None,
}

fn info_row(ink: Ink, label: &'static str, value: impl Into<SharedString>) -> AnyElement {
    kit::row(
        ink,
        None,
        Text::new(label),
        Some(kit::line(ink, value).truncate().into_any_element()),
    )
    .into_any_element()
}

fn option_lead(icon: Option<Logo>, any_logo: bool) -> OptionLead {
    match icon {
        Some(icon) => OptionLead::Logo(icon),
        None if any_logo => OptionLead::Blank,
        None => OptionLead::None,
    }
}

impl PaneFlowApp {
    pub(crate) fn render_general_content(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let config = &self.cached_config;

        let editor_value = config
            .external_editor
            .clone()
            .unwrap_or_else(|| "auto".to_string());
        let editor_opts: Vec<SelectOption> = EDITOR_PRESETS
            .iter()
            .map(|(label, val)| {
                (
                    (*label).to_string(),
                    editor_icon(val),
                    Value::String((*val).to_string()),
                    editor_value == *val,
                )
            })
            .collect();
        let editor_label = editor_opts
            .iter()
            .find(|(_, _, _, selected)| *selected)
            .map(|(label, _, _, _)| label.clone())
            .unwrap_or_else(|| editor_value.clone());

        let editor_row = self.general_select_row(
            GeneralDropdown::Editor,
            &search::DEFAULT_EDITOR,
            editor_label,
            editor_icon(&editor_value),
            editor_opts,
            "external_editor",
            ink,
            ui,
            cx,
        );

        let corner = config.floating_taskbar_corner.unwrap_or_default();
        let corner_opts: Vec<SelectOption> = TaskbarCorner::ALL
            .into_iter()
            .map(|choice| {
                (
                    choice.label().to_string(),
                    None,
                    Value::String(choice.wire_str().to_string()),
                    choice == corner,
                )
            })
            .collect();
        let corner_row = self.general_select_row(
            GeneralDropdown::TaskbarCorner,
            &search::FLOATING_TASKBAR_CORNER,
            corner.label().to_string(),
            None,
            corner_opts,
            "floating_taskbar_corner",
            ink,
            ui,
            cx,
        );

        let (matched, rows) = SearchCard::new()
            .row(&search::DEFAULT_EDITOR, editor_row)
            .row(&search::FLOATING_TASKBAR_CORNER, corner_row)
            .into_rows();
        let defaults_section = Block::new("Defaults")
            .top_gap(kit::SECTION_GAP)
            .found(matched)
            .child(kit::section(
                ink,
                "Defaults",
                None,
                kit::search_group(ink, rows),
            ))
            .finish();

        let (app_matched, app_rows) = SearchCard::new()
            .row(
                &search::APP_ICON,
                self.render_app_icon_row(window, ink, ui, cx),
            )
            .row(&search::ON_QUIT, self.keep_programs_row(ink, cx))
            .row(
                &search::SHOW_TRAY_ICON,
                self.appearance_toggle_row(
                    "show-tray-icon-toggle",
                    &search::SHOW_TRAY_ICON,
                    config.tray_icon_shown(),
                    "show_tray_icon",
                    ink,
                    cx,
                ),
            )
            .row(
                &search::KEEP_TRAY_ICON,
                self.appearance_toggle_row(
                    "keep-tray-icon-toggle",
                    &search::KEEP_TRAY_ICON,
                    config.tray_icon_kept_on_quit(),
                    "keep_tray_icon_on_quit",
                    ink,
                    cx,
                ),
            )
            .into_rows();
        let app_section = Block::new("App")
            .top_gap(kit::SECTION_GAP)
            .found(app_matched)
            .child(kit::section(
                ink,
                "App",
                None,
                kit::search_group(ink, app_rows),
            ))
            .finish();

        div()
            .flex()
            .flex_col()
            .child(self.render_installation_section(ink, cx))
            .child(self.render_update_section(ink, cx))
            .child(app_section)
            .child(defaults_section)
    }

    pub(crate) fn keeps_programs_on_quit(&self) -> bool {
        self.cached_config.resolved_on_quit() == OnQuit::Keep
    }

    pub(crate) fn set_keeps_programs_on_quit(&mut self, keep: bool, cx: &mut Context<Self>) {
        let choice = if keep { OnQuit::Keep } else { OnQuit::Stop };
        self.persist_setting(false, "on_quit", Value::from(choice.wire_str()), cx);
    }

    fn keep_programs_row(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let on = self.keeps_programs_on_quit();
        let title = search::ON_QUIT.title;
        kit::row(
            ink,
            None,
            Text::new(title),
            Some(
                kit::switch("keep-programs-toggle", title, on, ink)
                    .on_activate(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.set_keeps_programs_on_quit(!on, cx);
                    }))
                    .into_any_element(),
            ),
        )
        .into_any_element()
    }

    fn render_installation_section(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        use crate::update::install_method::InstallMethod;

        let method = &self.self_update.install_method;
        let location = match method {
            InstallMethod::WindowsMsi { install_path } => Some(install_path),
            InstallMethod::AppBundle { bundle_path } => Some(bundle_path),
            InstallMethod::AppImage { source_path, .. } => Some(source_path),
            InstallMethod::TarGz { app_dir } => Some(app_dir),
            _ => None,
        };
        let mut rows = vec![
            info_row(ink, "Version", env!("CARGO_PKG_VERSION")),
            info_row(
                ink,
                "Install method",
                crate::app::self_update_flow::install_method_label(method),
            ),
        ];
        if let Some(path) = location {
            rows.push(info_row(ink, "Location", path.display().to_string()));
        }
        let info = kit::button(
            "general-system-info",
            "System info…",
            kit::Tone::Secondary,
            kit::Size::Small,
            ink,
        )
        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.open_system_info_dialog(window, cx);
        }));
        let copy = kit::button(
            "general-copy-system-info",
            "Copy debug info",
            kit::Tone::Secondary,
            kit::Size::Small,
            ink,
        )
        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.copy_collected_system_info(window, cx);
        }));
        let actions = div().flex().flex_wrap().gap(px(8.)).child(info).child(copy);
        Block::new("Installation")
            .child(kit::section_with(
                ink,
                "Installation",
                None,
                actions,
                kit::separated(ink, rows),
            ))
            .finish()
    }

    fn render_update_section(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        use crate::app::self_update_flow::ManualUpdateCheck;
        use crate::update::checker::UpdateStatus;

        let checking = self.self_update.manual_check == Some(ManualUpdateCheck::Checking);
        let status = if checking {
            "Checking…".to_string()
        } else {
            match &self.self_update.update_status {
                Some(UpdateStatus::Available { version, .. }) => format!("{version} available"),
                Some(UpdateStatus::UpToDate) => "Up to date".to_string(),
                Some(UpdateStatus::Failed(_)) => "Could not check for updates".to_string(),
                Some(UpdateStatus::Checking) => "Checking…".to_string(),
                None => "Not checked".to_string(),
            }
        };
        let check = kit::button_with(
            "general-check-updates",
            "Check for updates",
            kit::Tone::Secondary,
            kit::Size::Small,
            false,
            !checking,
            ink,
        )
        .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.request_update_check(cx);
        }));
        let mut rows = vec![info_row(ink, "Status", status)];
        if self.server_out_of_date {
            let update = kit::button(
                "general-update-server",
                "Update server…",
                kit::Tone::Secondary,
                kit::Size::Small,
                ink,
            )
            .debug_selector(|| "general-update-server".into())
            .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.ask_to_update_server(cx);
            }));
            rows.push(
                kit::row(
                    ink,
                    None,
                    Text::new(crate::app::server_restart::NOTICE),
                    Some(update.into_any_element()),
                )
                .into_any_element(),
            );
        }
        Block::new("Updates")
            .top_gap(kit::SECTION_GAP)
            .child(kit::section_with(
                ink,
                "Updates",
                None,
                check,
                kit::separated(ink, rows),
            ))
            .finish()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn general_select_row(
        &self,
        which: GeneralDropdown,
        copy: &'static search::SettingCopy,
        current_label: String,
        current_icon: Option<Logo>,
        options: Vec<SelectOption>,
        config_key: &'static str,
        ink: Ink,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.general_dropdown == Some(which);

        let mut value = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .min_w_0();
        if let Some(icon) = current_icon {
            value = value.child(render_logo(icon.0, icon.1, px(14.), ink.primary));
        }
        value = value.child(
            div()
                .min_w_0()
                .text_size(px(kit::SIZE_SM))
                .text_color(ink.primary)
                .truncate()
                .child(current_label),
        );

        let mut trigger = select_trigger(
            SharedString::from(format!("general-dd-{config_key}")),
            copy.title,
            is_open,
            ui,
        )
        .on_press(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.general_dropdown = if is_open { None } else { Some(which) };
            this.settings_focus.focus(window, cx);
            cx.notify();
        }))
        .child(value)
        .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu(
                SharedString::from(format!("general-dd-list-{config_key}")),
                ui,
            )
            .on_mouse_down_out(cx.listener(move |this, _, _w, cx| {
                if this.general_dropdown == Some(which) {
                    this.general_dropdown = None;
                    cx.notify();
                }
            }));
            let any_logo = options.iter().any(|option| option.1.is_some());
            for (i, (label, icon, value, selected)) in options.into_iter().enumerate() {
                let value_for_click = value;
                let mut item = select_option((config_key, i), label.clone(), selected, ui)
                    .cursor(CursorStyle::Arrow);
                match option_lead(icon, any_logo) {
                    OptionLead::Logo(icon) => {
                        item = item.child(render_logo(
                            icon.0,
                            icon.1,
                            px(OPTION_LOGO_SIZE),
                            ui.text_color,
                        ));
                    }
                    OptionLead::Blank => {
                        item = item.child(div().flex_none().size(px(OPTION_LOGO_SIZE)));
                    }
                    OptionLead::None => {}
                }
                item = item.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(ui.text_color)
                        .child(label),
                );
                menu = menu.option(
                    item,
                    cx.listener(move |this, _: &(), _w, cx| {
                        this.general_dropdown = None;
                        this.persist_setting(false, config_key, value_for_click.clone(), cx);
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

pub(crate) const EDITOR_PRESETS: &[(&str, &str)] = &[
    ("Auto-detect", "auto"),
    ("Zed", "zed"),
    ("Cursor", "cursor"),
    ("WebStorm", "webstorm"),
    ("VS Code", "code"),
    ("Visual Studio", "visual_studio"),
    ("System default", "system"),
];

pub(crate) fn editor_icon(value: &str) -> Option<Logo> {
    match value {
        "zed" => Some(("icons/editor-zed.svg", false)),
        "code" => Some(("icons/editor-vscode.png", true)),
        "visual_studio" => Some(("icons/editor-visual-studio.png", true)),
        "cursor" => Some(("icons/editor-cursor.svg", false)),
        "webstorm" => Some(("icons/editor-webstorm.svg", true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{OptionLead, option_lead};

    #[test]
    fn an_option_without_a_logo_keeps_the_logo_column_when_its_siblings_have_one() {
        let zed = ("icons/editor-zed.svg", false);
        assert_eq!(option_lead(Some(zed), true), OptionLead::Logo(zed));
        assert_eq!(option_lead(None, true), OptionLead::Blank);
        assert_eq!(option_lead(None, false), OptionLead::None);
    }
}
