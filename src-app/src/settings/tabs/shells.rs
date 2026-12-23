use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, IntoElement, KeyDownEvent, ParentElement,
    SharedString, Styled, Window, div, prelude::*, px,
};
use paneflow_config::schema::Shell;
use serde_json::Value;

use super::agents::input_box_sized;
use crate::GeneralDropdown;
use crate::PaneFlowApp;
use crate::app::shells::{ShellDialog, ShellIcon, startup_choices};
use crate::settings::components::{
    ModalKey, deferred_select_menu, modal_key, select_chevron, select_menu, select_option,
    select_trigger,
};
use crate::settings::kit::{self, Ink, Size, Text, Tone};
use crate::settings::search::{self, Block, SearchCard};
use crate::ui_primitives::AccessibleControlExt;

const PAGE_DESCRIPTION: &str = "Choose what new tabs open, and customize the shells in the new tab \
     menu and the command palette.";
const STARTUP_HINT: &str = "An executable and its arguments. Use quotes to group arguments. Leave empty for the default shell.";
const COMMAND_HINT: &str =
    "The program to run and its arguments. Put quotes around paths with spaces.";
const ADMIN_HINT: &str = "Opens in its own window, after Windows asks for permission.";
const CUSTOM_COMMAND: &str = "Custom Command…";
const REMOVE_ICON: &str = "icons/settings/cancel-01.svg";
const ICON_SIZE: f32 = 18.;
const OPTION_ICON_SIZE: f32 = 14.;
const FIELD_HEIGHT: f32 = 32.;
const STARTUP_FIELD_WIDTH: f32 = 300.;

fn option_icon(icon: Option<ShellIcon>) -> AnyElement {
    match icon {
        Some(icon) => icon.render(OPTION_ICON_SIZE),
        None => div()
            .flex_none()
            .size(px(OPTION_ICON_SIZE))
            .into_any_element(),
    }
}

impl PaneFlowApp {
    pub(crate) fn render_shells_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let ink = Ink::of(crate::theme::active_palette());
        let choices = startup_choices(&self.cached_config);
        let custom =
            self.shells_page.custom_startup || !choices.iter().any(|choice| choice.selected);
        let mut startup = SearchCard::new().row(
            &search::DEFAULT_SHELL,
            self.render_startup_select(choices, custom, ink, cx),
        );
        if custom {
            startup = startup.fixed(self.render_startup_command(ink, cx));
        }
        let (matched, rows) = startup.into_rows();

        let shells = crate::terminal::shell::available_shells(&self.cached_config);
        let rows_of_shells: Vec<AnyElement> = shells
            .into_iter()
            .map(|shell| shell_row(shell, ink, cx))
            .collect();
        let actions = div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .pt(px(12.))
            .child(
                kit::button("shell-add", "Add Shell…", Tone::Primary, Size::Medium, ink)
                    .cursor(CursorStyle::Arrow)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_shell_editor(None, window, cx);
                    })),
            )
            .child(
                kit::button("shell-reset", "Reset…", Tone::Secondary, Size::Medium, ink)
                    .cursor(CursorStyle::Arrow)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if this.cached_config.shells.is_empty() {
                            this.show_toast("Shells are already at their defaults", cx);
                            return;
                        }
                        this.show_shell_dialog(ShellDialog::Reset, window, cx);
                    })),
            );

        div()
            .flex()
            .flex_col()
            .child(
                kit::page_description(ink, PAGE_DESCRIPTION)
                    .px(px(kit::TEXT_INSET))
                    .pb(px(kit::SECTION_GAP)),
            )
            .child(
                Block::new("Startup Command")
                    .found(matched)
                    .child(kit::section(
                        ink,
                        "Startup Command",
                        None,
                        kit::search_group(ink, rows),
                    ))
                    .finish(),
            )
            .child(
                Block::new("Shells")
                    .top_gap(kit::SECTION_GAP)
                    .child(kit::section(
                        ink,
                        "Shells",
                        None,
                        kit::separated(ink, rows_of_shells),
                    ))
                    .child(actions)
                    .finish(),
            )
            .into_any_element()
    }

    fn render_startup_select(
        &self,
        choices: Vec<crate::app::shells::StartupChoice>,
        custom: bool,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let is_open = self.general_dropdown == Some(GeneralDropdown::Shell);
        let shown = choices
            .iter()
            .find(|choice| choice.selected && !custom)
            .map(|choice| (choice.label.clone(), choice.icon));
        let (label, icon) = shown.unwrap_or_else(|| (CUSTOM_COMMAND.to_string(), None));
        let mut trigger =
            select_trigger("shells-startup", search::DEFAULT_SHELL.title, is_open, ui)
                .cursor(CursorStyle::Arrow)
                .on_press(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.general_dropdown = (!is_open).then_some(GeneralDropdown::Shell);
                    this.settings_focus.focus(window, cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .flex_1()
                        .min_w_0()
                        .children(icon.map(|icon| icon.render(OPTION_ICON_SIZE)))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(kit::SIZE_SM))
                                .text_color(ink.primary)
                                .truncate()
                                .child(label),
                        ),
                )
                .child(select_chevron(ui));

        if is_open {
            let mut menu = select_menu("shells-startup-list", ui).on_mouse_down_out(cx.listener(
                |this, _, _, cx| {
                    if this.general_dropdown == Some(GeneralDropdown::Shell) {
                        this.general_dropdown = None;
                        cx.notify();
                    }
                },
            ));
            let option = |index: usize, label: String, icon, selected| {
                select_option(
                    ("shells-startup-option", index),
                    label.clone(),
                    selected,
                    ui,
                )
                .cursor(CursorStyle::Arrow)
                .child(option_icon(icon))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(ui.text_color)
                        .child(label),
                )
            };
            let last = choices.len();
            for (index, choice) in choices.into_iter().enumerate() {
                let value = choice.value;
                menu = menu.option(
                    option(index, choice.label, choice.icon, choice.selected && !custom),
                    cx.listener(move |this, _: &(), _, cx| {
                        this.general_dropdown = None;
                        this.shells_page.custom_startup = false;
                        this.persist_setting(false, "default_shell", value.clone(), cx);
                    }),
                );
            }
            menu = menu.option(
                option(last, CUSTOM_COMMAND.to_string(), None, custom),
                cx.listener(|this, _: &(), window, cx| {
                    this.general_dropdown = None;
                    this.edit_startup_command(window, cx);
                }),
            );
            trigger = trigger.child(deferred_select_menu(menu));
        }

        kit::row(
            ink,
            None,
            Text::new(search::DEFAULT_SHELL.title),
            Some(trigger.into_any_element()),
        )
        .into_any_element()
    }

    fn render_startup_command(&self, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(modal_key(event), Some(ModalKey::Confirm)) {
                    cx.stop_propagation();
                    this.save_startup_command(window, cx);
                }
            }))
            .child(div().w(px(STARTUP_FIELD_WIDTH)).child(input_box_sized(
                self.shells_page.startup_command.clone(),
                true,
                FIELD_HEIGHT,
                ui,
            )))
            .child(
                kit::button(
                    "shells-startup-save",
                    "Save",
                    Tone::Secondary,
                    Size::Medium,
                    ink,
                )
                .cursor(CursorStyle::Arrow)
                .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.save_startup_command(window, cx);
                })),
            );
        kit::wide_row(
            ink,
            None,
            Text::new("Command").line(kit::line(ink, STARTUP_HINT)),
            Some(control.into_any_element()),
        )
        .into_any_element()
    }

    pub(crate) fn seed_startup_command(&mut self, cx: &mut Context<Self>) {
        let stored = self.cached_config.default_shell.clone().unwrap_or_default();
        let command = self
            .cached_config
            .listed_shell(stored.trim())
            .map_or(stored, |shell| shell.command);
        self.shells_page
            .startup_command
            .update(cx, |input, cx| input.set_value(command, cx));
    }

    fn edit_startup_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seed_startup_command(cx);
        self.shells_page.custom_startup = true;
        let focus = self
            .shells_page
            .startup_command
            .read(cx)
            .focus_handle
            .clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn save_startup_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = self.shells_page.startup_command.read(cx).value();
        let value = match command.trim() {
            "" => Value::Null,
            command => Value::String(command.to_string()),
        };
        self.shells_page.custom_startup = false;
        self.persist_setting(false, "default_shell", value, cx);
        self.settings_focus.focus(window, cx);
    }

    fn open_shell_editor(
        &mut self,
        shell: Option<Shell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, command, admin) = shell.as_ref().map_or_else(Default::default, |shell| {
            (shell.name.clone(), shell.command.clone(), shell.admin)
        });
        self.shells_page
            .name
            .update(cx, |input, cx| input.set_value(name, cx));
        self.shells_page
            .command
            .update(cx, |input, cx| input.set_value(command, cx));
        let dialog = ShellDialog::Edit {
            shell,
            admin,
            error: None,
        };
        self.show_shell_dialog(dialog, window, cx);
        let focus = self.shells_page.name.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
    }

    fn show_shell_dialog(
        &mut self,
        dialog: ShellDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.general_dropdown = None;
        self.shells_page.dialog = Some(dialog);
        self.agent_dialog_focus.focus(window, cx);
        cx.notify();
    }

    fn handle_shell_dialog_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match modal_key(event) {
            Some(ModalKey::Dismiss) => self.close_shell_dialog(window, cx),
            Some(ModalKey::Confirm) => self.save_shell_dialog(window, cx),
            None => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn render_shell_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let ink = Ink::of(crate::theme::active_palette());
        let (title, body, confirm, tone, form): (SharedString, _, _, _, _) =
            match self.shells_page.dialog.as_ref() {
                None => return div().into_any_element(),
                Some(ShellDialog::Edit {
                    shell,
                    admin,
                    error,
                }) => {
                    let (title, confirm) = match shell {
                        Some(_) => ("Edit Shell", "Save"),
                        None => ("Add Shell", "Add"),
                    };
                    let form = self.render_shell_form(*admin, error.clone(), ink, cx);
                    (title.into(), "", confirm, Tone::Primary, Some(form))
                }
                Some(ShellDialog::Remove(shell)) => (
                    format!("Remove {}?", shell.name).into(),
                    if shell.builtin {
                        "You can bring it back later with Reset."
                    } else {
                        "You'd have to add it again to get it back."
                    },
                    "Remove",
                    Tone::Danger,
                    None,
                ),
                Some(ShellDialog::Reset) => (
                    "Reset Shells?".into(),
                    "This removes the shells you added and puts the built-in ones back.",
                    "Reset",
                    Tone::Danger,
                    None,
                ),
            };
        let card = kit::dialog("shell-dialog", ink, title, body)
            .track_focus(&self.agent_dialog_focus)
            .on_key_down(cx.listener(Self::handle_shell_dialog_key_down))
            .children(form)
            .child(kit::dialog_footer(
                None,
                vec![
                    kit::button(
                        "shell-dialog-cancel",
                        "Cancel",
                        Tone::Secondary,
                        Size::Medium,
                        ink,
                    )
                    .cursor(CursorStyle::Arrow)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_shell_dialog(window, cx);
                    }))
                    .into_any_element(),
                    kit::button("shell-dialog-confirm", confirm, tone, Size::Medium, ink)
                        .cursor(CursorStyle::Arrow)
                        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.save_shell_dialog(window, cx);
                        }))
                        .into_any_element(),
                ],
            ));
        kit::backdrop(
            "shell-dialog-backdrop",
            ink,
            card,
            cx.listener(|this, _, window, cx| this.close_shell_dialog(window, cx)),
        )
    }

    fn render_shell_form(
        &self,
        admin: bool,
        error: Option<SharedString>,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let input = |entity: &gpui::Entity<_>, mono| {
            input_box_sized(entity.clone(), mono, FIELD_HEIGHT, ui)
        };
        let hint = match error {
            Some(error) => kit::line_in(ink.danger, error),
            None => kit::line(ink, COMMAND_HINT),
        };
        let form = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(kit::field(
                ink,
                "Name",
                input(&self.shells_page.name, false),
                None,
            ))
            .child(kit::field(
                ink,
                "Command",
                input(&self.shells_page.command, true),
                Some(hint.into_any_element()),
            ));
        if !cfg!(windows) {
            return form.into_any_element();
        }
        let toggle = kit::switch("shell-admin", "Run as administrator", admin, ink)
            .cursor(CursorStyle::Arrow)
            .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(ShellDialog::Edit { admin, .. }) = this.shells_page.dialog.as_mut() {
                    *admin = !*admin;
                    cx.notify();
                }
            }));
        form.child(kit::group(ink).child(kit::row(
            ink,
            None,
            Text::new("Run as administrator").line(kit::line(ink, ADMIN_HINT)),
            Some(toggle.into_any_element()),
        )))
        .into_any_element()
    }
}

fn shell_row(shell: Shell, ink: Ink, cx: &mut Context<PaneFlowApp>) -> AnyElement {
    let program = if shell.admin {
        format!("{} *", shell.program_label())
    } else {
        shell.program_label()
    };
    let id = shell.id.clone();
    let lead = ShellIcon::of(&shell).render(ICON_SIZE);
    let name = shell.name.clone();
    let edited = shell.clone();
    let control = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(kit::mono_line(ink, program))
        .child(
            kit::button(
                SharedString::from(format!("shell-edit-{id}")),
                "Edit",
                Tone::Secondary,
                Size::Small,
                ink,
            )
            .aria_label(SharedString::from(format!("Edit {name}")))
            .cursor(CursorStyle::Arrow)
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_shell_editor(Some(edited.clone()), window, cx);
            })),
        )
        .child(
            kit::icon_button(
                SharedString::from(format!("shell-remove-{id}")),
                format!("Remove {name}"),
                REMOVE_ICON,
                ink,
            )
            .cursor(CursorStyle::Arrow)
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_shell_dialog(ShellDialog::Remove(shell.clone()), window, cx);
            })),
        );
    kit::wide_row(
        ink,
        Some(lead),
        Text::new(name),
        Some(control.into_any_element()),
    )
    .into_any_element()
}
