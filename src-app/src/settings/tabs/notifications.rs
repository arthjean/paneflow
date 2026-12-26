use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, Div, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::*, px,
};
use paneflow_config::schema::NotificationSound;
use serde_json::json;

use crate::GeneralDropdown;
use crate::PaneFlowApp;
use crate::pane_state::PaneState;
use crate::settings::components::{
    deferred_select_menu, select_chevron, select_menu, select_option, select_trigger,
};
use crate::settings::kit::{self, Ink, Text};
use crate::settings::search::{self, Block, SearchCard, SettingCopy};
use crate::ui_primitives::{AccessibleControlExt as _, TooltipDelayExt as _, text_tooltip};

const PAGE_DESCRIPTION: &str =
    "Choose which sounds play when a program in another tab changes status.";
const VOLUME_STEPS: u8 = 10;
const REMOVE_ICON: &str = "icons/settings/remove-01.svg";
const ADD_ICON: &str = "icons/settings/add-01.svg";

fn volume_step(volume: f32) -> u8 {
    (volume * f32::from(VOLUME_STEPS)).round() as u8
}

fn described(copy: &'static SettingCopy, row: Div) -> AnyElement {
    row.id(SharedString::from(format!("notifications-{}", copy.title)))
        .relative()
        .delayed_tooltip(text_tooltip(copy.description))
        .into_any_element()
}

fn section(label: &'static str, first: bool, ink: Ink, card: SearchCard) -> AnyElement {
    let (matched, rows) = card.into_rows();
    Block::new(label)
        .top_gap(if first { 0. } else { kit::SECTION_GAP })
        .found(matched)
        .child(kit::section(ink, label, None, kit::search_group(ink, rows)))
        .finish()
}

impl PaneFlowApp {
    pub(crate) fn render_notifications_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let ink = Ink::of(crate::theme::active_palette());
        let settings = self.cached_config.notifications;
        let toggle = |copy, key, on, cx: &mut Context<Self>| {
            Self::notification_switch(copy, key, on, ink, cx)
        };
        let general = SearchCard::new()
            .row(
                &search::TERMINAL_BELL,
                toggle(
                    &search::TERMINAL_BELL,
                    "terminal_bell",
                    settings.terminal_bell_enabled(),
                    cx,
                ),
            )
            .row(
                &search::SOUND_VOLUME,
                Self::sound_volume_row(settings.volume(), ink, cx),
            )
            .row(
                &search::MUTE_ALL_SOUNDS,
                toggle(
                    &search::MUTE_ALL_SOUNDS,
                    "mute_all",
                    settings.mute_all.unwrap_or(false),
                    cx,
                ),
            );
        let mut status = SearchCard::new();
        for (copy, key, on) in [
            (
                &search::STATUS_WORKING,
                "status_working",
                settings.working_enabled(),
            ),
            (
                &search::STATUS_BLOCKED,
                "status_blocked",
                settings.blocked_enabled(),
            ),
            (
                &search::STATUS_ERROR,
                "status_error",
                settings.error_enabled(),
            ),
            (&search::STATUS_DONE, "status_done", settings.done_enabled()),
        ] {
            status = status.row(copy, toggle(copy, key, on, cx));
        }
        for (copy, key, state, sound) in [
            (
                &search::SOUND_WORKING,
                "sound_working",
                PaneState::Working,
                settings.working_sound(),
            ),
            (
                &search::SOUND_BLOCKED,
                "sound_blocked",
                PaneState::Blocked,
                settings.blocked_sound(),
            ),
            (
                &search::SOUND_ERROR,
                "sound_error",
                PaneState::Error,
                settings.error_sound(),
            ),
            (
                &search::SOUND_DONE,
                "sound_done",
                PaneState::Done,
                settings.done_sound(),
            ),
        ] {
            status = status.row(
                copy,
                self.status_sound_row(copy, key, state, sound, ink, cx),
            );
        }
        for (copy, key, on) in [
            (
                &search::TAB_ACTIVITY,
                "tab_activity",
                settings.tab_activity_enabled(),
            ),
            (
                &search::IDLE_IN_ACTIVITY,
                "idle_in_activity",
                settings.idle_in_activity_enabled(),
            ),
            (
                &search::ANIMATE_BLOCKED_TABS,
                "animate_blocked_tabs",
                settings.animate_blocked_tabs_enabled(),
            ),
        ] {
            status = status.row(copy, toggle(copy, key, on, cx));
        }
        let mut system = SearchCard::new();
        for (copy, key, on) in [
            (
                &search::SYSTEM_NOTIFICATIONS,
                "system_notifications",
                self.cached_config.system_notifications_enabled(),
            ),
            (
                &search::TASKBAR_BADGE,
                "taskbar_badge",
                settings.taskbar_badge_enabled(),
            ),
            (
                &search::TERMINAL_NOTIFICATIONS,
                "terminal_notifications",
                settings.terminal_notifications_enabled(),
            ),
        ] {
            system = system.row(copy, toggle(copy, key, on, cx));
        }

        div()
            .flex()
            .flex_col()
            .child(
                kit::page_description(ink, PAGE_DESCRIPTION)
                    .px(px(kit::TEXT_INSET))
                    .pb(px(kit::SECTION_GAP)),
            )
            .child(section("General", true, ink, general))
            .child(section("Program Status", false, ink, status))
            .child(section("System Notifications", false, ink, system))
            .into_any_element()
    }

    fn notification_switch(
        copy: &'static SettingCopy,
        key: &'static str,
        on: bool,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let switch = kit::switch(
            SharedString::from(format!("notifications-switch-{key}")),
            copy.title,
            on,
            ink,
        )
        .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.persist_notification_setting(key, json!(!on), cx);
        }));
        described(
            copy,
            kit::row(
                ink,
                None,
                Text::new(copy.title),
                Some(switch.into_any_element()),
            ),
        )
    }

    fn sound_volume_row(volume: f32, ink: Ink, cx: &mut Context<Self>) -> AnyElement {
        let step = volume_step(volume);
        let button = |id, label, icon, to: Option<u8>, cx: &mut Context<Self>| {
            kit::step_button(id, label, icon, to.is_some(), ink).when_some(to, |button, to| {
                button.on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let volume = f64::from(to) / f64::from(VOLUME_STEPS);
                    this.persist_notification_setting("volume", json!(volume), cx);
                    this.preview_sound(this.cached_config.notifications.done_sound());
                }))
            })
        };
        let lower = button(
            "notifications-volume-dec",
            "Lower the volume",
            REMOVE_ICON,
            step.checked_sub(1),
            cx,
        );
        let raise = button(
            "notifications-volume-inc",
            "Raise the volume",
            ADD_ICON,
            (step < VOLUME_STEPS).then_some(step + 1),
            cx,
        );
        let label = format!("{}%", u32::from(step) * 100 / u32::from(VOLUME_STEPS));
        described(
            &search::SOUND_VOLUME,
            kit::row(
                ink,
                None,
                Text::new(search::SOUND_VOLUME.title),
                Some(kit::stepper(ink, label, lower, raise).into_any_element()),
            ),
        )
    }

    fn status_sound_row(
        &self,
        copy: &'static SettingCopy,
        key: &'static str,
        state: PaneState,
        current: NotificationSound,
        ink: Ink,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let which = GeneralDropdown::StatusSound(state);
        let is_open = self.general_dropdown == Some(which);
        let mut trigger = select_trigger(
            SharedString::from(format!("notifications-dd-{key}")),
            copy.title,
            is_open,
            ui,
        )
        .on_press(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.general_dropdown = (!is_open).then_some(which);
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
                .child(current.label()),
        )
        .child(select_chevron(ui));
        if is_open {
            let app = cx.weak_entity();
            let mut menu = select_menu(
                SharedString::from(format!("notifications-dd-list-{key}")),
                ui,
            )
            .on_preview(move |index, cx| {
                if let (Some(app), Some(sound)) = (app.upgrade(), NotificationSound::ALL.get(index))
                {
                    app.read(cx).preview_sound(*sound);
                }
            })
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                if this.general_dropdown == Some(which) {
                    this.general_dropdown = None;
                    cx.notify();
                }
            }));
            for (index, sound) in NotificationSound::ALL.into_iter().enumerate() {
                let option = select_option((key, index), sound.label(), sound == current, ui)
                    .cursor(CursorStyle::Arrow)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui.text_color)
                            .child(sound.label()),
                    );
                menu = menu.option(
                    option,
                    cx.listener(move |this, _: &(), _, cx| {
                        this.general_dropdown = None;
                        this.persist_notification_setting(key, json!(sound.wire_str()), cx);
                        this.preview_sound(sound);
                    }),
                );
            }
            trigger = trigger.child(deferred_select_menu(menu));
        }
        described(
            copy,
            kit::row(
                ink,
                None,
                Text::new(copy.title),
                Some(trigger.into_any_element()),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_volume_reads_in_steps_of_ten_percent() {
        assert_eq!(volume_step(0.), 0);
        assert_eq!(volume_step(0.7), 7);
        assert_eq!(volume_step(1.), VOLUME_STEPS);
    }
}
