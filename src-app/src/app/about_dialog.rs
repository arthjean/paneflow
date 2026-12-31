use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Styled, Window, accesskit::Role, div, prelude::*, px,
};

use std::time::SystemTime;

use crate::PaneFlowApp;
use crate::app::self_update_flow::{ManualUpdateCheck, SystemPackageKind, UpdateState};
use crate::settings::components::{MODAL_PADDING, modal_backdrop, modal_card, modal_key};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{BODY, TooltipDelayExt as _, text_tooltip};
use crate::update::checker::UpdateStatus;

const DIALOG_WIDTH: Pixels = px(320.);
const DIALOG_TITLE: Pixels = px(16.);
const APP_ICON_SIZE: Pixels = px(80.);
const CARD_RADIUS: Pixels = crate::app::constants::PANE_RADIUS;
const CLOSE_SIZE: Pixels = px(24.);
const CLOSE_INSET: Pixels = px(12.);
const CLOSE_GLYPH_SIZE: Pixels = px(12.);
const VERSION: &str = env!("CARGO_PKG_VERSION");
const BUILD_DATE: &str = env!("PANEFLOW_BUILD_DATE");
const COPYRIGHT_HOLDER: &str = "Arthur Jean";
const CHECK_FOR_UPDATES: &str = "Check for Updates";
const CHECKING_FOR_UPDATES: &str = "Checking for Updates…";
const UP_TO_DATE: &str = "Up to Date";
const DISABLED_FILL_ALPHA: f32 = 0.5;
const DISABLED_INK_ALPHA: f32 = 0.7;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub(crate) fn build_date_label(iso: &str) -> Option<(String, u32)> {
    let mut parts = iso.splitn(3, '-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let name = MONTHS.get(month.checked_sub(1)?)?;
    (1..=31)
        .contains(&day)
        .then(|| (format!("{name} {day}, {year}"), year))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AboutUpdateAction {
    Check,
    Install,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AboutUpdateButton {
    pub(crate) label: String,
    pub(crate) action: Option<AboutUpdateAction>,
}

pub(crate) fn about_update_button(
    state: Option<UpdateState>,
    last_check: Option<ManualUpdateCheck>,
    checked_here: bool,
) -> AboutUpdateButton {
    use AboutUpdateAction::{Check, Install};
    let checking = last_check == Some(ManualUpdateCheck::Checking);
    let (label, action) = match state {
        Some(UpdateState::ReadyToRestart) => ("Restart to Update", Some(Install)),
        Some(UpdateState::Restarting) => ("Restarting…", None),
        Some(UpdateState::Downloading) => ("Downloading Update…", None),
        Some(UpdateState::Installing) => ("Installing Update…", None),
        _ if checking => (CHECKING_FOR_UPDATES, None),
        Some(UpdateState::Available | UpdateState::InstallFailed) => {
            ("Install Update", Some(Install))
        }
        Some(UpdateState::SystemManaged(SystemPackageKind::RpmOstree)) => {
            ("Update via rpm-ostree", Some(Install))
        }
        Some(UpdateState::SystemManaged(SystemPackageKind::Other)) => {
            ("Update via Package Manager", Some(Install))
        }
        None if checked_here && last_check == Some(ManualUpdateCheck::UpToDate) => {
            (UP_TO_DATE, None)
        }
        None => (CHECK_FOR_UPDATES, Some(Check)),
    };
    AboutUpdateButton {
        label: label.to_string(),
        action,
    }
}

fn about_update_control(
    button: &AboutUpdateButton,
    ui: crate::theme::ColorPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let shell = div()
        .id("about-check-updates")
        .debug_selector(|| "about-check-updates".into())
        .px(px(10.))
        .py(px(4.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM);
    let label = button.label.clone();
    let shown = {
        let label = label.clone();
        div().debug_selector(|| label.clone()).child(label.clone())
    };
    if button.action.is_none() {
        return shell
            .rounded(crate::ui_primitives::ROW_RADIUS)
            .bg(ui.surface_hover_color.opacity(DISABLED_FILL_ALPHA))
            .text_color(ui.text_muted_color.opacity(DISABLED_INK_ALPHA))
            .role(Role::Button)
            .aria_label(label.clone())
            .child(shown);
    }
    crate::ui_primitives::squircle_skin(
        shell
            .cursor(gpui::CursorStyle::Arrow)
            .text_color(ui.text_color),
        "about-check-updates-squircle",
        crate::ui_primitives::ROW_RADIUS,
        Some(ui.surface_hover_color),
        None,
    )
    .child(crate::ui_primitives::button_hover())
    .role(Role::Button)
    .aria_label(label)
    .child(shown)
    .on_activate(on_click)
}

pub(crate) struct AboutDialog {
    focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    checked_here: bool,
    last_checked: Option<SystemTime>,
}

impl PaneFlowApp {
    pub(crate) fn open_about_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.about_dialog.is_some() {
            return;
        }
        let return_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.about_dialog = Some(AboutDialog {
            focus,
            return_focus,
            checked_here: false,
            last_checked: None,
        });
        cx.notify();
        let read = cx.background_spawn(async {
            crate::update::last_check::read_in(&paneflow_home::paneflow_home()?)
        });
        cx.spawn(async move |this, cx| {
            let saved = read.await;
            let _ = this.update(cx, |app, cx| {
                if let Some(dialog) = app.about_dialog.as_mut() {
                    dialog.last_checked = dialog.last_checked.max(saved);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn note_update_checked(&mut self, status: &UpdateStatus) {
        if matches!(status, UpdateStatus::Checking | UpdateStatus::Failed(_)) {
            return;
        }
        if let Some(dialog) = self.about_dialog.as_mut() {
            dialog.last_checked = Some(SystemTime::now());
        }
    }

    fn close_about_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.about_dialog.take() else {
            return;
        };
        if let Some(return_focus) = dialog.return_focus {
            return_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn handle_about_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if modal_key(event).is_none() {
            return;
        }
        self.close_about_dialog(window, cx);
        cx.stop_propagation();
    }

    pub(crate) fn render_about_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.about_dialog.as_ref() else {
            return div().into_any_element();
        };
        let ui = crate::theme::active_palette();
        let built = build_date_label(BUILD_DATE);
        let update_button = about_update_button(
            self.update_state(),
            self.self_update.manual_check,
            dialog.checked_here,
        );
        let last_checked = dialog.last_checked;
        let update_action = update_button.action;
        let line = |text: String| {
            div()
                .text_size(BODY)
                .text_color(ui.text_muted_color)
                .child(text)
        };
        let copyright = match &built {
            Some((_, year)) => format!("Copyright {year} {COPYRIGHT_HOLDER}"),
            None => format!("Copyright {COPYRIGHT_HOLDER}"),
        };

        let close = div()
            .id("about-close")
            .debug_selector(|| "about-close".into())
            .absolute()
            .top(CLOSE_INSET)
            .right(CLOSE_INSET)
            .size(CLOSE_SIZE)
            .flex()
            .items_center()
            .justify_center()
            .rounded(crate::ui_primitives::icon_button_radius(CLOSE_SIZE))
            .child(crate::ui_primitives::button_hover())
            .accessible_control(Role::Button, "Close")
            .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_about_dialog(window, cx);
                cx.stop_propagation();
            }))
            .child(
                gpui::svg()
                    .path("icons/close.svg")
                    .size(CLOSE_GLYPH_SIZE)
                    .flex_none()
                    .text_color(ui.text_muted_color),
            );

        let body = div()
            .flex()
            .flex_col()
            .items_center()
            .px(MODAL_PADDING)
            .pt(px(28.))
            .pb(px(24.))
            .child(div().flex_none().size(APP_ICON_SIZE).child(
                crate::device_svg::stretched_device_svg(
                    crate::window_chrome::title_bar::APP_ICON_LARGE,
                    gpui::size(1., 1.),
                ),
            ))
            .child(
                div()
                    .pt(px(8.))
                    .text_size(DIALOG_TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui.text_color)
                    .child("Paneflow"),
            )
            .child(
                div()
                    .pt(px(6.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(line(format!("Version {VERSION}")))
                    .children(
                        built
                            .as_ref()
                            .map(|(date, _)| line(format!("Built on {date}"))),
                    ),
            )
            .child(div().pt(px(16.)).child(line(copyright)))
            .child(
                div().pt(px(20.)).child(
                    about_update_control(
                        &update_button,
                        ui,
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(dialog) = this.about_dialog.as_mut() {
                                dialog.checked_here =
                                    update_action == Some(AboutUpdateAction::Check);
                            }
                            match update_action {
                                Some(AboutUpdateAction::Check) => this.request_update_check(cx),
                                Some(AboutUpdateAction::Install) => {
                                    this.kickoff_self_update_install(cx)
                                }
                                None => {}
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .when_some(last_checked, |control, checked| {
                        control
                            .relative()
                            .delayed_tooltip(move |trigger, window, cx| {
                                text_tooltip(crate::update::last_check::tooltip(
                                    checked,
                                    SystemTime::now(),
                                ))(trigger, window, cx)
                            })
                    }),
                ),
            );

        let card = modal_card(
            "about-dialog",
            DIALOG_WIDTH,
            CARD_RADIUS,
            ui,
            div().child(body).child(close),
        )
        .debug_selector(|| "about-dialog".into())
        .role(Role::Dialog)
        .aria_label("About Paneflow")
        .track_focus(&dialog.focus)
        .on_key_down(cx.listener(Self::handle_about_key_down));

        modal_backdrop(
            "about-dialog-backdrop",
            card,
            cx.listener(|this, _, window, cx| {
                this.close_about_dialog(window, cx);
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AboutUpdateAction, AboutUpdateButton, about_update_button, build_date_label};
    use crate::app::self_update_flow::{ManualUpdateCheck, SystemPackageKind, UpdateState};

    #[test]
    fn the_update_button_follows_the_update_state() {
        use AboutUpdateAction::{Check, Install};
        use ManualUpdateCheck::{Available, Checking, Failed, UpToDate};
        let release = || Some(UpdateState::Available);
        let system = |kind| Some(UpdateState::SystemManaged(kind));
        let cases = [
            (None, None, false, "Check for Updates", Some(Check)),
            (
                None,
                Some(UpToDate),
                false,
                "Check for Updates",
                Some(Check),
            ),
            (None, Some(UpToDate), true, "Up to Date", None),
            (None, Some(Failed), true, "Check for Updates", Some(Check)),
            (None, Some(Checking), true, "Checking for Updates…", None),
            (None, Some(Checking), false, "Checking for Updates…", None),
            (
                release(),
                Some(Checking),
                true,
                "Checking for Updates…",
                None,
            ),
            (release(), None, false, "Install Update", Some(Install)),
            (
                release(),
                Some(Available),
                true,
                "Install Update",
                Some(Install),
            ),
            (
                Some(UpdateState::Downloading),
                Some(Available),
                true,
                "Downloading Update…",
                None,
            ),
            (
                Some(UpdateState::Installing),
                None,
                false,
                "Installing Update…",
                None,
            ),
            (
                Some(UpdateState::ReadyToRestart),
                None,
                false,
                "Restart to Update",
                Some(Install),
            ),
            (
                Some(UpdateState::Restarting),
                None,
                false,
                "Restarting…",
                None,
            ),
            (
                Some(UpdateState::InstallFailed),
                None,
                false,
                "Install Update",
                Some(Install),
            ),
            (
                system(SystemPackageKind::Other),
                None,
                false,
                "Update via Package Manager",
                Some(Install),
            ),
            (
                system(SystemPackageKind::RpmOstree),
                None,
                false,
                "Update via rpm-ostree",
                Some(Install),
            ),
        ];
        for (state, last_check, checked_here, label, action) in cases {
            assert_eq!(
                about_update_button(state, last_check, checked_here),
                AboutUpdateButton {
                    label: label.to_string(),
                    action,
                },
                "{state:?} {last_check:?} {checked_here}"
            );
        }
    }

    #[test]
    fn the_build_date_reads_as_a_us_english_date_with_its_year() {
        assert_eq!(
            build_date_label("2026-12-09"),
            Some(("December 9, 2026".to_string(), 2026))
        );
        assert_eq!(
            build_date_label("2027-01-31"),
            Some(("January 31, 2027".to_string(), 2027))
        );
        assert_eq!(build_date_label("2026-13-01"), None);
        assert_eq!(build_date_label("unknown"), None);
    }
}
