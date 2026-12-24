use std::time::Duration;

use paneflow_serve::state_store::NoticeReason;

use crate::PaneFlowApp;
use crate::app::layout_bridge::client::LayoutNotice;
use crate::telemetry::event::{
    Architecture, OperatingSystem, SessionErrorCategory, TelemetryEvent, TelemetryVersion,
    UpdateAssetFormat,
};
use crate::telemetry::tags::{install_method_value, update_error_category};
use crate::update::{self, UpdateError};

const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn posthog_endpoint() -> (&'static str, &'static str) {
    (
        option_env!("POSTHOG_API_KEY").unwrap_or(""),
        option_env!("POSTHOG_HOST").unwrap_or("https://eu.i.posthog.com"),
    )
}

impl PaneFlowApp {
    pub(crate) fn emit_session_corrupted(&self, notice: &LayoutNotice) {
        let error = match notice.reason {
            NoticeReason::Damaged | NoticeReason::UnreadableSession => SessionErrorCategory::Data,
            NoticeReason::Newer => SessionErrorCategory::UnsupportedVersion,
            NoticeReason::SessionFileChanged => return,
        };
        self.telemetry.capture(TelemetryEvent::session_corrupted(
            error,
            notice.kept_bytes,
            notice.kept_age_seconds,
            true,
        ));
    }

    pub(crate) fn emit_app_started(&self, is_first_run: bool) {
        let Some(app_version) = telemetry_version(env!("CARGO_PKG_VERSION")) else {
            return;
        };
        self.telemetry.capture(TelemetryEvent::app_started(
            OperatingSystem::current(),
            Architecture::current(),
            app_version,
            install_method_value(&self.self_update.install_method),
            is_first_run,
        ));
    }

    pub(crate) fn emit_app_exited_and_flush(&self) {
        self.telemetry.capture(TelemetryEvent::app_exited(
            self.launch_instant.elapsed().as_secs(),
        ));
        self.telemetry.flush_blocking(SHUTDOWN_FLUSH_TIMEOUT);
    }

    pub(crate) fn emit_update_success(&self) {
        let Some(from_version) = telemetry_version(env!("CARGO_PKG_VERSION")) else {
            return;
        };
        let to_version = match self.self_update.update_status.as_ref() {
            Some(update::checker::UpdateStatus::Available { version, .. }) => {
                TelemetryVersion::parse(version)
            }
            _ => None,
        };
        self.telemetry.capture(TelemetryEvent::update_installed(
            from_version,
            to_version,
            install_method_value(&self.self_update.install_method),
        ));
    }

    pub(crate) fn emit_update_failure(&self, error: &UpdateError) {
        let Some(from_version) = telemetry_version(env!("CARGO_PKG_VERSION")) else {
            return;
        };
        let to_version = match self.self_update.update_status.as_ref() {
            Some(update::checker::UpdateStatus::Available { version, .. }) => {
                TelemetryVersion::parse(version)
            }
            _ => None,
        };
        self.telemetry
            .capture(TelemetryEvent::update_install_failed(
                from_version,
                to_version,
                install_method_value(&self.self_update.install_method),
                update_error_category(error),
            ));
    }

    pub(crate) fn emit_update_dismissed(&self) {
        let to_version = match self.self_update.update_status.as_ref() {
            Some(update::checker::UpdateStatus::Available { version, .. }) => version.as_str(),
            _ => "unknown",
        };
        emit_update_dismissed_via(&self.telemetry, env!("CARGO_PKG_VERSION"), to_version);
    }
}

fn telemetry_version(value: &str) -> Option<TelemetryVersion> {
    let version = TelemetryVersion::parse(value);
    if version.is_none() {
        log::debug!("telemetry: invalid release version; event dropped");
    }
    version
}

pub(crate) fn emit_update_check_started(
    telemetry: &crate::telemetry::client::TelemetryClient,
    current_version: &str,
) {
    let Some(current_version) = telemetry_version(current_version) else {
        return;
    };
    telemetry.capture(TelemetryEvent::update_check_started(current_version));
}

pub(crate) fn emit_update_available(
    telemetry: &crate::telemetry::client::TelemetryClient,
    from_version: &str,
    to_version: &str,
    asset_format: UpdateAssetFormat,
) {
    let (Some(from_version), Some(to_version)) = (
        telemetry_version(from_version),
        telemetry_version(to_version),
    ) else {
        return;
    };
    telemetry.capture(TelemetryEvent::update_available(
        from_version,
        to_version,
        asset_format,
    ));
}

pub(crate) fn emit_update_dismissed_via(
    telemetry: &crate::telemetry::client::TelemetryClient,
    from_version: &str,
    to_version: &str,
) {
    let Some(from_version) = telemetry_version(from_version) else {
        return;
    };
    telemetry.capture(TelemetryEvent::update_dismissed(
        from_version,
        TelemetryVersion::parse(to_version),
    ));
}
