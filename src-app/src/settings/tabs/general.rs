use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, IntoElement, ParentElement, SharedString, Styled,
    div, prelude::*, px,
};
use paneflow_config::schema::{NotifyWhenAgentWaiting, OnQuit};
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
const GENERAL_INTRO: &str =
    "Your editor and shell, what quitting does, and when Paneflow notifies you.";

#[derive(Debug, PartialEq, Eq)]
enum OptionLead {
    Logo(Logo),
    Blank,
    None,
}

fn option_lead(icon: Option<Logo>, any_logo: bool) -> OptionLead {
    match icon {
        Some(icon) => OptionLead::Logo(icon),
        None if any_logo => OptionLead::Blank,
        None => OptionLead::None,
    }
}

impl PaneFlowApp {
    pub(crate) fn render_general_heading(&self, title: gpui::Div) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(kit::TEXT_INSET))
            .pb(px(kit::SECTION_GAP))
            .child(title)
            .child(kit::page_description(
                Ink::of(crate::theme::active_palette()),
                GENERAL_INTRO,
            ))
            .into_any_element()
    }

    pub(crate) fn render_general_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

        #[cfg(target_os = "windows")]
        let shells: Vec<(&str, String)> = vec![
            ("PowerShell", "pwsh.exe".to_string()),
            ("Windows PowerShell", "powershell.exe".to_string()),
            ("Command Prompt", "cmd.exe".to_string()),
            (
                "Git Bash",
                crate::terminal::shell::find_windows_git_bash()
                    .unwrap_or_else(|| "bash.exe".to_string()),
            ),
        ];
        #[cfg(not(target_os = "windows"))]
        let shells: Vec<(&str, String)> = vec![
            ("zsh", "/bin/zsh".to_string()),
            ("bash", "/bin/bash".to_string()),
            ("sh", "/bin/sh".to_string()),
            ("fish", "/usr/bin/fish".to_string()),
        ];

        let current_shell = config.default_shell.clone().unwrap_or_default();
        let shell_opts: Vec<SelectOption> = shells
            .iter()
            .map(|(label, val)| {
                (
                    (*label).to_string(),
                    None,
                    Value::String(val.clone()),
                    shell_preset_eq(&current_shell, val),
                )
            })
            .collect();
        let shell_label = shell_opts
            .iter()
            .find(|(_, _, _, selected)| *selected)
            .map(|(label, _, _, _)| label.clone())
            .unwrap_or_else(|| {
                if current_shell.is_empty() {
                    "System default".to_string()
                } else {
                    current_shell.clone()
                }
            });

        let shell_row = self.general_select_row(
            GeneralDropdown::Shell,
            &search::DEFAULT_SHELL,
            shell_label,
            None,
            shell_opts,
            "default_shell",
            ink,
            ui,
            cx,
        );

        let on_quit = config.resolved_on_quit();
        let quit_opts: Vec<SelectOption> = [
            (OnQuit::Ask, "Ask every time"),
            (OnQuit::Keep, "Keep sessions running"),
            (OnQuit::Stop, "Stop everything"),
        ]
        .into_iter()
        .map(|(choice, label)| {
            (
                label.to_string(),
                None,
                Value::String(choice.wire_str().to_string()),
                choice == on_quit,
            )
        })
        .collect();
        let quit_label = quit_opts
            .iter()
            .find(|(_, _, _, selected)| *selected)
            .map(|(label, _, _, _)| label.clone())
            .unwrap_or_default();
        let quit_row = self.general_select_row(
            GeneralDropdown::OnQuit,
            &search::ON_QUIT,
            quit_label,
            None,
            quit_opts,
            "on_quit",
            ink,
            ui,
            cx,
        );

        let (matched, rows) = SearchCard::new()
            .row(&search::DEFAULT_EDITOR, editor_row)
            .row(&search::DEFAULT_SHELL, shell_row)
            .row(&search::ON_QUIT, quit_row)
            .into_rows();
        let defaults_section = Block::new("Defaults")
            .found(matched)
            .child(kit::section(
                ink,
                "Defaults",
                None,
                kit::search_group(ink, rows),
            ))
            .finish();

        div()
            .flex()
            .flex_col()
            .child(defaults_section)
            .child(self.render_notifications_section(ink, cx))
    }

    fn render_notifications_section(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.cached_config.agent_panel.as_ref().is_some_and(|p| {
            p.resolved_notify_when_agent_waiting() != NotifyWhenAgentWaiting::Never
        });
        let target = if enabled {
            Value::String("Never".to_string())
        } else {
            Value::String("PrimaryScreen".to_string())
        };
        let switch = kit::switch(
            "row-native-notifications",
            search::NATIVE_NOTIFICATIONS.title,
            enabled,
            ink,
        )
        .on_activate(cx.listener(move |this, _: &ClickEvent, _window, cx| {
            this.persist_agent_panel_setting("notify_when_agent_waiting", target.clone(), cx);
        }));
        let (matched, rows) = SearchCard::new()
            .row(
                &search::NATIVE_NOTIFICATIONS,
                kit::row(
                    ink,
                    None,
                    setting_copy(&search::NATIVE_NOTIFICATIONS, ink),
                    Some(switch.into_any_element()),
                ),
            )
            .into_rows();

        Block::new("Notifications")
            .top_gap(kit::SECTION_GAP)
            .found(matched)
            .child(kit::section(
                ink,
                "Notifications",
                None,
                kit::search_group(ink, rows),
            ))
            .finish()
    }

    #[allow(clippy::too_many_arguments)]
    fn general_select_row(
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
            setting_copy(copy, ink),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }
}

fn setting_copy(copy: &search::SettingCopy, ink: Ink) -> Text {
    Text::new(copy.title).line(kit::line(ink, copy.description))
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

fn shell_preset_eq(stored: &str, chip: &str) -> bool {
    fn has_separator(s: &str) -> bool {
        s.contains(['/', '\\'])
    }

    fn path_key(s: &str) -> String {
        s.replace('/', "\\").to_ascii_lowercase()
    }

    fn stem(s: &str) -> String {
        let base = s
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(s)
            .to_ascii_lowercase();
        base.trim_end_matches(".exe").to_string()
    }

    if stored.is_empty() {
        false
    } else if has_separator(stored) && has_separator(chip) {
        path_key(stored) == path_key(chip)
    } else {
        stem(stored) == stem(chip)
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

    #[test]
    fn shell_preset_matches_bare_names_by_basename() {
        assert!(super::shell_preset_eq(
            "bash.exe",
            r"C:\Program Files\Git\bin\bash.exe"
        ));
        assert!(super::shell_preset_eq(
            r"C:\Program Files\Git\bin\bash.exe",
            "bash.exe"
        ));
    }

    #[test]
    fn shell_preset_does_not_label_explicit_wsl_bash_as_git_bash() {
        assert!(!super::shell_preset_eq(
            r"C:\Windows\System32\bash.exe",
            r"C:\Program Files\Git\bin\bash.exe"
        ));
    }
}
