use crate::ui_primitives::AccessibleControlExt as _;
use std::time::Duration;

use gpui::{Context, Div, InteractiveElement, ParentElement, Styled, WeakEntity, div, px};

use super::view::{BrowserView, OpenFailure};
use crate::browser_runtime::{self, Phase, megabytes};
use crate::settings::kit::{self, Ink, Size, Tone};

const POLL: Duration = Duration::from_millis(150);

impl BrowserView {
    pub(crate) fn prompt_install(&mut self, cx: &mut Context<Self>) {
        self.failure = Some(OpenFailure::NotInstalled);
        self.watch_install(cx);
        cx.notify();
    }

    pub(crate) fn watch_install(&mut self, cx: &mut Context<Self>) {
        browser_runtime::look_up();
        if self.install_poll.is_some() {
            return;
        }
        self.install_poll = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let mut shown: Option<Phase> = None;
            loop {
                cx.background_executor().timer(POLL).await;
                let phase = browser_runtime::phase();
                let keep = this
                    .update(cx, |view, cx| {
                        if view.failure != Some(OpenFailure::NotInstalled) {
                            view.install_poll = None;
                            cx.notify();
                            return false;
                        }
                        if let Phase::Installed(_) = phase {
                            view.install_finished(cx);
                            return false;
                        }
                        if shown.as_ref() != Some(&phase) {
                            shown = Some(phase);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn install_finished(&mut self, cx: &mut Context<Self>) {
        self.install_poll = None;
        self.failure = None;
        let url = self.shown_url().to_string();
        if !url.is_empty() {
            self.open(url, cx);
        }
        cx.notify();
    }

    fn act(&mut self, action: impl FnOnce(), cx: &mut Context<Self>) {
        action();
        self.install_poll = None;
        self.watch_install(cx);
        cx.notify();
    }

    pub(crate) fn render_install(&self, ink: Ink, cx: &mut Context<Self>) -> Div {
        let phase = browser_runtime::phase();
        let (title, body) = install_copy(&phase);
        let column = div()
            .max_w(px(420.))
            .px(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .text_center()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(ink.primary)
                    .child(title),
            )
            .child(
                div()
                    .id("browser-install-body")
                    .text_size(px(12.))
                    .text_color(ink.secondary)
                    .child(body),
            );
        let action = match &phase {
            Phase::Offered(_) | Phase::PackageOffered(_) => "install",
            Phase::Downloading { .. } | Phase::PackageInstalling { .. } => "cancel",
            Phase::Failed { .. } | Phase::Unavailable(_) => "retry",
            Phase::Idle
            | Phase::LookingUp
            | Phase::Installing(_)
            | Phase::Installed(_)
            | Phase::Command { .. } => "none",
        };
        let actions = div()
            .debug_selector(move || format!("browser-install-action-{action}"))
            .pt(px(12.))
            .flex()
            .flex_row()
            .justify_center()
            .gap(px(8.));
        let button = match phase {
            Phase::Offered(offer) => Some(
                kit::button(
                    "browser-install",
                    format!("Install ({} MB)", offer.megabytes()),
                    Tone::Primary,
                    Size::Medium,
                    ink,
                )
                .on_activate(cx.listener(move |this, _, _, cx| {
                    let offer = offer.clone();
                    this.act(move || browser_runtime::install(offer), cx);
                })),
            ),
            Phase::PackageOffered(offer) => Some(
                kit::button(
                    "browser-install",
                    format!("Install ({} MB)", offer.megabytes()),
                    Tone::Primary,
                    Size::Medium,
                    ink,
                )
                .on_activate(cx.listener(move |this, _, _, cx| {
                    let offer = offer.clone();
                    this.act(move || browser_runtime::install_package(offer), cx);
                })),
            ),
            Phase::Downloading { .. } | Phase::PackageInstalling { .. } => Some(
                kit::button(
                    "browser-install-cancel",
                    "Cancel",
                    Tone::Secondary,
                    Size::Medium,
                    ink,
                )
                .on_activate(cx.listener(|this, _, _, cx| {
                    this.act(browser_runtime::cancel, cx);
                })),
            ),
            Phase::Failed { .. } | Phase::Unavailable(_) => Some(
                kit::button(
                    "browser-install-retry",
                    "Retry",
                    Tone::Primary,
                    Size::Medium,
                    ink,
                )
                .on_activate(cx.listener(|this, _, _, cx| {
                    this.act(browser_runtime::retry, cx);
                })),
            ),
            Phase::Idle
            | Phase::LookingUp
            | Phase::Installing(_)
            | Phase::Installed(_)
            | Phase::Command { .. } => None,
        };
        match button {
            Some(button) => column.child(actions.child(button)),
            None => column,
        }
    }
}

pub(crate) fn install_copy(phase: &Phase) -> (String, String) {
    match phase {
        Phase::Idle | Phase::LookingUp => (
            "The browser engine is not installed".to_string(),
            "Paneflow is looking up its browser engine. Nothing is downloaded until you choose Install."
                .to_string(),
        ),
        Phase::Offered(offer) => (
            "Install the browser engine".to_string(),
            format!(
                "Paneflow shows pages with its own browser engine, Chromium through CEF {}. Installing downloads {} MB from {}, checks Paneflow's release signature, then unpacks it into your Paneflow folder. Nothing is downloaded until you choose Install.",
                offer.cef_version.split('+').next().unwrap_or(&offer.cef_version),
                offer.megabytes(),
                offer.source
            ),
        ),
        Phase::Unavailable(reason) => (
            "The browser engine is not available yet".to_string(),
            format!("Paneflow found no browser engine it can install: {reason}."),
        ),
        Phase::Downloading { offer, progress } => (
            "Downloading the browser engine".to_string(),
            format!(
                "{} of {} MB from {}. Nothing is unpacked before the signature is checked.",
                megabytes(progress.downloaded),
                offer.megabytes(),
                offer.source
            ),
        ),
        Phase::Installing(_) => (
            "Installing the browser engine".to_string(),
            "Checking the signature and unpacking.".to_string(),
        ),
        Phase::Failed { message, .. } => (
            "The browser engine was not installed".to_string(),
            message.clone(),
        ),
        Phase::Installed(version) => (
            "The browser engine is installed".to_string(),
            format!("Browser runtime {version} is ready."),
        ),
        Phase::PackageOffered(offer) => (
            "Install the browser engine".to_string(),
            format!(
                "Paneflow shows pages with its own browser engine, Chromium through CEF {}. Installing adds the package {} ({} MB) from Paneflow's package repository, {}, through your system's package manager, and the system then asks for an administrator's confirmation. Nothing is installed until you choose Install and confirm.",
                offer
                    .offer
                    .cef_version
                    .split('+')
                    .next()
                    .unwrap_or(&offer.offer.cef_version),
                offer.name(),
                offer.megabytes(),
                offer.manager.repository()
            ),
        ),
        Phase::PackageInstalling { offer, percent } => (
            "Installing the browser engine".to_string(),
            format!(
                "Your system's package manager is installing {}{}. If the system asks for an administrator's confirmation, nothing is installed until it is given.",
                offer.name(),
                percent.map(|percent| format!(", {percent}%")).unwrap_or_default()
            ),
        ),
        Phase::Command {
            command,
            repository,
            ..
        } => (
            "Install the browser engine".to_string(),
            format!(
                "Paneflow cannot install packages here because PackageKit is not running. Install the browser engine from Paneflow's package repository, {repository}, with `{command}`. Paneflow notices the installation and opens the page."
            ),
        ),
    }
}

pub(crate) fn update_copy(update: &browser_runtime::Update) -> Option<String> {
    use browser_runtime::Update;
    match update {
        Update::Idle | Update::Dismissed => None,
        Update::Offered(offer) => Some(format!(
            "Browser engine {} is available: {} ({} MB) from {}. Installing it asks for an administrator's confirmation.",
            offer.offer.version,
            offer.name(),
            offer.megabytes(),
            offer.manager.repository()
        )),
        Update::Command { version, command } => Some(format!(
            "Browser engine {version} is available. Install it with `{command}`."
        )),
        Update::Installing { offer, percent } => Some(format!(
            "Installing browser engine {}{}.",
            offer.offer.version,
            percent
                .map(|percent| format!(", {percent}%"))
                .unwrap_or_default()
        )),
        Update::Failed { message, .. } => Some(message.clone()),
        Update::Installed(version) => Some(format!(
            "Browser engine {version} is installed. Paneflow tries it the next time the engine starts and keeps the current one until it does."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_browser_runtime::{Offer, Progress};

    fn offer() -> Offer {
        Offer {
            version: "1.0.0".to_string(),
            cef_version: "156.0.31+ge603d97+chromium-156.0.8078.100".to_string(),
            protocol_versions: vec![10],
            target: "x86_64-unknown-linux-gnu".to_string(),
            archive_name: "a".to_string(),
            archive_url: "https://github.com/a".to_string(),
            signature_url: "https://github.com/a.minisig".to_string(),
            bytes: 157_943_294,
            sha256: "0".to_string(),
            source: "https://github.com/arthjean/paneflow/releases/tag/browser-runtime-v1.0.0"
                .to_string(),
        }
    }

    #[test]
    fn the_prompt_states_what_its_size_and_its_source_before_anything_is_downloaded() {
        let (title, body) = install_copy(&Phase::Offered(offer()));
        assert_eq!(title, "Install the browser engine");
        assert!(body.contains("Chromium through CEF 156.0.31"), "{body}");
        assert!(body.contains("158 MB"), "{body}");
        assert!(body.contains("browser-runtime-v1.0.0"), "{body}");
        assert!(body.contains("Nothing is downloaded until you choose Install"));
    }

    #[gpui::test]
    fn every_tab_waiting_for_the_engine_leaves_the_prompt_once_it_is_installed(
        cx: &mut gpui::TestAppContext,
    ) {
        browser_runtime::set(Phase::Downloading {
            offer: offer(),
            progress: Progress {
                downloaded: 0,
                total: offer().bytes,
            },
        });
        let waiting = |cx: &mut gpui::TestAppContext| {
            let (view, _) = cx.add_window_view(|_, cx| {
                let mut view = BrowserView::new(1, cx);
                view.failure = Some(OpenFailure::NotInstalled);
                view.watch_install(cx);
                view
            });
            view
        };
        let first = waiting(cx);
        let second = waiting(cx);
        cx.executor().advance_clock(POLL);
        cx.run_until_parked();

        browser_runtime::set(Phase::Installed("1.0.0".to_string()));
        cx.executor().advance_clock(POLL);
        cx.run_until_parked();

        for view in [first, second] {
            view.read_with(cx, |view, _| {
                assert_eq!(view.failure, None, "the tab left the install prompt");
                assert!(view.install_poll.is_none());
            });
        }
    }

    #[gpui::test]
    fn the_prompt_in_the_tab_offers_install_then_cancel_then_retry(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_, cx| {
            let mut view = BrowserView::new(1, cx);
            view.failure = Some(OpenFailure::NotInstalled);
            view
        });
        cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
        for (phase, action) in [
            (Phase::Offered(offer()), "browser-install-action-install"),
            (
                Phase::Downloading {
                    offer: offer(),
                    progress: Progress {
                        downloaded: 1,
                        total: offer().bytes,
                    },
                },
                "browser-install-action-cancel",
            ),
            (
                Phase::Failed {
                    offer: Some(offer()),
                    message: "Download interrupted. Retry?".to_string(),
                },
                "browser-install-action-retry",
            ),
        ] {
            browser_runtime::set(phase);
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert!(
                cx.debug_bounds(action).is_some(),
                "the tab draws the {action} action"
            );
        }
    }

    #[gpui::test]
    fn a_newer_packaged_engine_is_offered_in_a_bar_that_installs_only_on_request(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_view, cx) = cx.add_window_view(|_, cx| BrowserView::new(1, cx));
        cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
        let system = browser_runtime::SystemOffer {
            offer: offer(),
            package: paneflow_packagekit::PackageOffer {
                version: "1.0.0".to_string(),
                package: paneflow_packagekit::Package::from_id(
                    "paneflow-browser-runtime-1.0.0;1.0.0;amd64;paneflow",
                    false,
                )
                .unwrap(),
                bytes: Some(137_117_148),
                unused: Vec::new(),
            },
            manager: paneflow_packagekit::Manager::Apt,
        };
        for (update, drawn, absent) in [
            (
                browser_runtime::Update::Offered(system.clone()),
                [
                    "browser-runtime-update-action-install",
                    "browser-runtime-update-action-dismiss",
                ],
                "browser-runtime-update-action-cancel",
            ),
            (
                browser_runtime::Update::Installing {
                    offer: system.clone(),
                    percent: Some(40),
                },
                [
                    "browser-runtime-update",
                    "browser-runtime-update-action-cancel",
                ],
                "browser-runtime-update-action-install",
            ),
        ] {
            browser_runtime::set_update(update);
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            for selector in drawn {
                assert!(
                    cx.debug_bounds(selector).is_some(),
                    "the bar draws {selector}"
                );
            }
            assert!(
                cx.debug_bounds(absent).is_none(),
                "the bar does not draw {absent}"
            );
        }
        browser_runtime::set_update(browser_runtime::Update::Dismissed);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(cx.debug_bounds("browser-runtime-update").is_none());
        assert_eq!(
            update_copy(&browser_runtime::Update::Offered(system)).unwrap(),
            "Browser engine 1.0.0 is available: paneflow-browser-runtime-1.0.0 (138 MB) from https://pkg.paneflow.dev/apt. Installing it asks for an administrator's confirmation."
        );
    }

    #[test]
    fn a_download_in_progress_shows_its_share_and_its_source() {
        let (_, body) = install_copy(&Phase::Downloading {
            offer: offer(),
            progress: Progress {
                downloaded: 40_000_000,
                total: 157_943_294,
            },
        });
        assert!(body.starts_with("40 of 158 MB"), "{body}");
    }
}
