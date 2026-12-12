use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Styled, Window, accesskit::Role, div, prelude::*, px,
};

use crate::PaneFlowApp;
use crate::settings::components::{MODAL_PADDING, modal_backdrop, modal_card, modal_key};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::BODY;
use crate::update::checker::UpdateStatus;
use crate::window_chrome::title_bar::{SystemPackageKind, UpdatePill};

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
const CHECKING_FOR_UPDATES: &str = "Checking…";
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
    pub(crate) emphasized: bool,
}

pub(crate) fn about_update_button(
    pill: Option<&UpdatePill>,
    status: Option<&UpdateStatus>,
) -> AboutUpdateButton {
    use AboutUpdateAction::{Check, Install};
    let (label, action, emphasized) = match pill {
        Some(UpdatePill::Checking) => (CHECKING_FOR_UPDATES.to_string(), None, false),
        Some(UpdatePill::UpToDate) => (UP_TO_DATE.to_string(), None, false),
        Some(UpdatePill::CheckFailed) => ("Try Again".to_string(), Some(Check), false),
        Some(UpdatePill::Available(version)) => {
            (format!("Update to {version}"), Some(Install), true)
        }
        Some(UpdatePill::Downloading) => ("Downloading…".to_string(), None, false),
        Some(UpdatePill::Installing) => ("Installing…".to_string(), None, false),
        Some(UpdatePill::ReadyToRestart) => ("Restart to Update".to_string(), Some(Install), true),
        Some(UpdatePill::Restarting) => ("Restarting…".to_string(), None, false),
        Some(UpdatePill::InstallFailed) => ("Retry Update".to_string(), Some(Install), false),
        Some(UpdatePill::SystemManaged(SystemPackageKind::RpmOstree)) => {
            ("Update via rpm-ostree".to_string(), Some(Install), false)
        }
        Some(UpdatePill::SystemManaged(SystemPackageKind::Other)) => (
            "Update via Package Manager".to_string(),
            Some(Install),
            false,
        ),
        None if status == Some(&UpdateStatus::UpToDate) => (UP_TO_DATE.to_string(), None, false),
        None => (CHECK_FOR_UPDATES.to_string(), Some(Check), false),
    };
    AboutUpdateButton {
        label,
        action,
        emphasized,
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
    if button.action.is_none() {
        return shell
            .rounded(crate::ui_primitives::ROW_RADIUS)
            .bg(ui.surface_hover_color.opacity(DISABLED_FILL_ALPHA))
            .text_color(ui.text_muted_color.opacity(DISABLED_INK_ALPHA))
            .role(Role::Button)
            .aria_label(label.clone())
            .child(label);
    }
    let (resting, hovered, ink) = if button.emphasized {
        let blue = gpui::Hsla::from(gpui::rgb(
            crate::window_chrome::title_bar::UPDATE_AVAILABLE_BLUE,
        ));
        let hovered = gpui::Hsla {
            l: (blue.l - 0.05).max(0.0),
            ..blue
        };
        (blue, hovered, gpui::white())
    } else {
        (
            ui.surface_hover_color,
            crate::ui_primitives::lerp_color(
                ui.surface_hover_color,
                ui.text_color,
                crate::settings::components::CONTROL_HOVER_TOWARD_TEXT,
            ),
            ui.text_color,
        )
    };
    crate::ui_primitives::squircle_skin(
        shell
            .cursor(gpui::CursorStyle::PointingHand)
            .text_color(ink),
        "about-check-updates-squircle",
        crate::ui_primitives::ROW_RADIUS,
        Some(resting),
        Some(hovered),
    )
    .accessible_control(Role::Button, label.clone())
    .child(label)
    .on_activate(on_click)
}

pub(crate) struct AboutDialog {
    focus: FocusHandle,
    return_focus: Option<FocusHandle>,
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
        });
        cx.notify();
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
            self.update_pill().as_ref(),
            self.self_update.update_status.as_ref(),
        );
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
            .hover(move |style| style.bg(crate::ui_primitives::icon_button_wash(ui.text_color)))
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
            .child(div().pt(px(20.)).child(about_update_control(
                &update_button,
                ui,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    match update_action {
                        Some(AboutUpdateAction::Check) => this.request_update_check(cx),
                        Some(AboutUpdateAction::Install) => {
                            this.self_update.manual_check = None;
                            this.kickoff_self_update_install(cx);
                        }
                        None => {}
                    }
                    cx.stop_propagation();
                }),
            )));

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
    use crate::update::checker::UpdateStatus;
    use crate::window_chrome::title_bar::{SystemPackageKind, UpdatePill};

    fn button(
        label: &str,
        action: Option<AboutUpdateAction>,
        emphasized: bool,
    ) -> AboutUpdateButton {
        AboutUpdateButton {
            label: label.to_string(),
            action,
            emphasized,
        }
    }

    #[test]
    fn the_update_button_follows_the_update_state() {
        use AboutUpdateAction::{Check, Install};
        let available = UpdateStatus::Available {
            version: "0.21.0".to_string(),
            url: String::new(),
            asset_url: None,
            asset_format: None,
        };
        let cases = [
            (None, None, button("Check for Updates", Some(Check), false)),
            (
                None,
                Some(&UpdateStatus::Failed),
                button("Check for Updates", Some(Check), false),
            ),
            (
                None,
                Some(&UpdateStatus::UpToDate),
                button("Up to Date", None, false),
            ),
            (
                Some(UpdatePill::UpToDate),
                Some(&UpdateStatus::UpToDate),
                button("Up to Date", None, false),
            ),
            (
                Some(UpdatePill::Checking),
                None,
                button("Checking…", None, false),
            ),
            (
                Some(UpdatePill::CheckFailed),
                None,
                button("Try Again", Some(Check), false),
            ),
            (
                Some(UpdatePill::Available("0.21.0".to_string())),
                Some(&available),
                button("Update to 0.21.0", Some(Install), true),
            ),
            (
                Some(UpdatePill::Downloading),
                Some(&available),
                button("Downloading…", None, false),
            ),
            (
                Some(UpdatePill::Installing),
                Some(&available),
                button("Installing…", None, false),
            ),
            (
                Some(UpdatePill::ReadyToRestart),
                Some(&available),
                button("Restart to Update", Some(Install), true),
            ),
            (
                Some(UpdatePill::Restarting),
                Some(&available),
                button("Restarting…", None, false),
            ),
            (
                Some(UpdatePill::InstallFailed),
                Some(&available),
                button("Retry Update", Some(Install), false),
            ),
            (
                Some(UpdatePill::SystemManaged(SystemPackageKind::Other)),
                Some(&available),
                button("Update via Package Manager", Some(Install), false),
            ),
            (
                Some(UpdatePill::SystemManaged(SystemPackageKind::RpmOstree)),
                Some(&available),
                button("Update via rpm-ostree", Some(Install), false),
            ),
        ];
        for (pill, status, expected) in cases {
            assert_eq!(
                about_update_button(pill.as_ref(), status),
                expected,
                "{pill:?} {status:?}"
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
