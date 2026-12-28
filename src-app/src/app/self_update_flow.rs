use gpui::{ClipboardItem, Context, Window};

use crate::window_chrome::title_bar::{SystemPackageKind, UpdatePill};
use crate::{DismissUpdate, PaneFlowApp, StartSelfUpdate, TOAST_HOLD_MS, ToastAction, update};
use update::checker::UpdateStatus;

const WATCHDOG_MARGIN: std::time::Duration = std::time::Duration::from_secs(5 * 60);

const DOWNLOAD_WATCHDOG: std::time::Duration = update::verified_download::ASSET_TRANSFER
    .http
    .total
    .saturating_add(update::LONGEST_PLATFORM_INSTALL)
    .saturating_add(WATCHDOG_MARGIN);

pub(crate) fn install_method_label(method: &update::install_method::InstallMethod) -> &'static str {
    match method {
        update::install_method::InstallMethod::AppImage { .. } => "appimage",
        update::install_method::InstallMethod::TarGz { .. } => "targz",
        update::install_method::InstallMethod::AppBundle { .. } => "app-bundle",
        update::install_method::InstallMethod::WindowsMsi { .. } => "windows-msi",
        update::install_method::InstallMethod::SystemPackage { .. } => "system-package",
        update::install_method::InstallMethod::ExternallyManaged { .. } => "externally-managed",
        update::install_method::InstallMethod::Unknown => "unknown",
    }
}

fn unknown_install_uses_targz() -> bool {
    cfg!(target_os = "linux")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManualUpdateCheck {
    Checking,
    UpToDate,
    Available,
    Failed,
}

pub(crate) fn settle_manual_check(status: &UpdateStatus) -> Option<ManualUpdateCheck> {
    match status {
        UpdateStatus::Checking => None,
        UpdateStatus::Available { .. } => Some(ManualUpdateCheck::Available),
        UpdateStatus::UpToDate => Some(ManualUpdateCheck::UpToDate),
        UpdateStatus::Failed => Some(ManualUpdateCheck::Failed),
    }
}

pub(crate) fn resolve_update_pill(
    manual_check: Option<ManualUpdateCheck>,
    update_status: Option<&UpdateStatus>,
    self_update_status: &update::SelfUpdateStatus,
    install_method: &update::install_method::InstallMethod,
) -> Option<UpdatePill> {
    match manual_check {
        Some(ManualUpdateCheck::Checking) => return Some(UpdatePill::Checking),
        Some(ManualUpdateCheck::UpToDate) => return Some(UpdatePill::UpToDate),
        Some(ManualUpdateCheck::Failed) => return Some(UpdatePill::CheckFailed),
        Some(ManualUpdateCheck::Available) | None => {}
    }
    let Some(UpdateStatus::Available { version, .. }) = update_status else {
        return None;
    };
    if let Some(kind) = system_managed_kind(install_method) {
        return Some(UpdatePill::SystemManaged(kind));
    }
    Some(match self_update_status {
        update::SelfUpdateStatus::Idle => UpdatePill::Available(version.clone()),
        update::SelfUpdateStatus::Downloading => UpdatePill::Downloading,
        update::SelfUpdateStatus::Installing => UpdatePill::Installing,
        update::SelfUpdateStatus::ReadyToRestart => UpdatePill::ReadyToRestart,
        update::SelfUpdateStatus::Errored => UpdatePill::InstallFailed,
    })
}

fn system_managed_kind(
    install_method: &update::install_method::InstallMethod,
) -> Option<SystemPackageKind> {
    use update::install_method::{InstallMethod, PackageManager};
    match install_method {
        InstallMethod::SystemPackage {
            manager: PackageManager::RpmOstree,
        } => Some(SystemPackageKind::RpmOstree),
        InstallMethod::SystemPackage {
            manager: PackageManager::Other,
        }
        | InstallMethod::ExternallyManaged { .. } => Some(SystemPackageKind::Other),
        _ => None,
    }
}

pub(crate) fn is_strict_semver(raw: &str) -> bool {
    let rest = raw.strip_prefix('v').unwrap_or(raw);
    let mut completed_parts: usize = 0;
    let mut segment_len: usize = 0;
    for ch in rest.chars() {
        match ch {
            '0'..='9' => segment_len = segment_len.saturating_add(1),
            '.' => {
                if segment_len == 0 {
                    return false;
                }
                completed_parts = completed_parts.saturating_add(1);
                segment_len = 0;
            }
            _ => return false,
        }
    }
    if segment_len == 0 {
        return false;
    }
    completed_parts.saturating_add(1) == 3
}

impl PaneFlowApp {
    pub(crate) fn update_pill(&self) -> Option<UpdatePill> {
        if self.self_update.restart_requested && self.session_exit_pending {
            return Some(UpdatePill::Restarting);
        }
        resolve_update_pill(
            self.self_update.manual_check,
            self.self_update.update_status.as_ref(),
            &self.self_update.self_update_status,
            &self.self_update.install_method,
        )
    }

    pub(crate) fn request_update_check(&mut self, cx: &mut Context<Self>) {
        self.self_update.dismissed_version = None;
        self.self_update.manual_check = Some(ManualUpdateCheck::Checking);
        self.self_update.check_trigger.request();
        cx.notify();
    }

    pub(crate) fn report_manual_update_check(
        &mut self,
        status: &UpdateStatus,
        cx: &mut Context<Self>,
    ) {
        if self.self_update.manual_check != Some(ManualUpdateCheck::Checking) {
            return;
        }
        let Some(settled) = settle_manual_check(status) else {
            return;
        };
        self.self_update.manual_check = Some(settled);
        cx.notify();
        if !matches!(
            settled,
            ManualUpdateCheck::UpToDate | ManualUpdateCheck::Failed
        ) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    crate::app::constants::UPDATE_CHECK_PILL_HOLD_MS,
                ))
                .await;
            let _ = this.update(cx, |app, cx| {
                if matches!(
                    app.self_update.manual_check,
                    Some(ManualUpdateCheck::UpToDate | ManualUpdateCheck::Failed)
                ) {
                    app.self_update.manual_check = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn handle_start_self_update(
        &mut self,
        _: &StartSelfUpdate,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.self_update.manual_check = None;
        self.kickoff_self_update_install(cx);
    }

    pub(crate) fn handle_dismiss_update(
        &mut self,
        _: &DismissUpdate,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.self_update.manual_check.take() == Some(ManualUpdateCheck::Failed) {
            cx.notify();
            return;
        }
        self.emit_update_dismissed();
        if let Some(update::checker::UpdateStatus::Available { version, .. }) =
            self.self_update.update_status.take()
        {
            self.self_update.dismissed_version = Some(version);
        }
        cx.notify();
    }

    fn on_preinstall_success(&mut self, cx: &mut Context<Self>) {
        self.self_update.self_update_status = update::SelfUpdateStatus::ReadyToRestart;
        self.self_update.quiet_retry = false;
        self.save_session(cx);
        self.emit_update_success();
        cx.notify();
    }

    fn enter_downloading(&mut self, label: &'static str, cx: &mut Context<Self>) {
        let generation = self.self_update.download_generation.wrapping_add(1);
        self.self_update.download_generation = generation;
        self.self_update.self_update_status = update::SelfUpdateStatus::Downloading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            smol::Timer::after(DOWNLOAD_WATCHDOG).await;
            let _ = this.update(cx, |app, cx| {
                if app.self_update.download_generation == generation
                    && app.self_update.self_update_status.is_busy()
                {
                    log::warn!(
                        "self-update/{label}: watchdog fired after {DOWNLOAD_WATCHDOG:?} - \
                         worker wedged in {:?}; resetting via record_update_failure",
                        app.self_update.self_update_status,
                    );
                    app.record_update_failure(
                        label,
                        &anyhow::Error::new(update::UpdateError::Timeout),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(crate) fn kickoff_self_update_install(&mut self, cx: &mut Context<Self>) {
        if self.session_exit_pending {
            return;
        }
        if matches!(
            self.self_update.self_update_status,
            update::SelfUpdateStatus::ReadyToRestart
        ) {
            log::info!("self-update: ReadyToRestart click - checking for unsaved changes");
            self.self_update.restart_requested = true;
            self.request_update_restart(cx);
            return;
        }

        if let update::install_method::InstallMethod::ExternallyManaged { explanation } =
            &self.self_update.install_method
        {
            crate::user_clipboard::copy(cx, ClipboardItem::new_string(explanation.clone()));
            self.push_toast(explanation.clone(), Vec::new(), TOAST_HOLD_MS * 4, cx);
            return;
        }

        if self.self_update.self_update_status.is_busy() {
            return;
        }

        if let update::install_method::InstallMethod::SystemPackage { manager } =
            &self.self_update.install_method
        {
            let version = match &self.self_update.update_status {
                Some(update::checker::UpdateStatus::Available { version, .. }) => version.clone(),
                _ => return,
            };

            if !is_strict_semver(&version) {
                log::warn!(
                    "self-update/system-package: refusing malformed version string: {version:?}"
                );
                self.show_toast("Update unavailable - invalid release tag".to_string(), cx);
                return;
            }

            if matches!(manager, update::install_method::PackageManager::RpmOstree) {
                crate::user_clipboard::copy(
                    cx,
                    ClipboardItem::new_string("rpm-ostree upgrade".to_string()),
                );
                self.push_toast(
                    "PaneFlow detects an immutable distribution. Update must be run via `rpm-ostree upgrade` at the system level - the update has been copied to your clipboard.".to_string(),
                    Vec::new(),
                    TOAST_HOLD_MS * 4,
                    cx,
                );
                return;
            }

            #[cfg(not(target_os = "linux"))]
            let run_pkexec = false;
            #[cfg(target_os = "linux")]
            let run_pkexec = matches!(
                manager,
                update::install_method::PackageManager::Dnf
                    | update::install_method::PackageManager::Apt
                    | update::install_method::PackageManager::Zypper
            );

            if !run_pkexec {
                let command = system_package_update_command(Some(manager), &version);
                crate::user_clipboard::copy(cx, ClipboardItem::new_string(command.clone()));
                self.show_toast(format!("Copied: {command}"), cx);
                return;
            }

            #[cfg(target_os = "linux")]
            {
                let manager_owned = manager.clone();
                let manager_label: &'static str = match manager_owned {
                    update::install_method::PackageManager::Dnf => "dnf",
                    update::install_method::PackageManager::Apt => "apt",
                    update::install_method::PackageManager::Zypper => "zypper",
                    update::install_method::PackageManager::Other => "system-package",
                    update::install_method::PackageManager::RpmOstree => "rpm-ostree",
                };
                self.enter_downloading(manager_label, cx);

                cx.spawn(async move |this, cx| {
                    let result = smol::unblock({
                        let manager_for_worker = manager_owned.clone();
                        let version_for_worker = version.clone();
                        move || {
                            update::linux::system_package::run_update(
                                &manager_for_worker,
                                &version_for_worker,
                            )
                        }
                    })
                    .await;

                    match result {
                        Ok(()) => {
                            let restart_path = std::path::PathBuf::from("/usr/bin/paneflow");
                            let _ = this.update(cx, |app, cx| {
                                app.on_preinstall_success(cx);
                            });
                            cx.update(|cx| {
                                log::info!(
                                    "self-update/{manager_label}: pre-installed - restart pending at /usr/bin/paneflow"
                                );
                                cx.set_restart_path(restart_path);
                            });
                        }
                        Err(err) => {
                            let classified = update::UpdateError::classify(&err);
                            let _ = this.update(cx, |app, cx| match classified {
                                update::UpdateError::InstallDeclined { .. } => {
                                    app.self_update.self_update_status = update::SelfUpdateStatus::Idle;
                                    app.show_toast("Update cancelled".to_string(), cx);
                                    cx.notify();
                                }
                                update::UpdateError::EnvironmentBroken { .. } => {
                                    let command = system_package_update_command(
                                        Some(&manager_owned),
                                        &version,
                                    );
                                    crate::user_clipboard::copy(cx, ClipboardItem::new_string(
                                        command.clone(),
                                    ));
                                    app.self_update.self_update_status = update::SelfUpdateStatus::Idle;
                                    app.show_toast(format!("Copied: {command}"), cx);
                                    cx.notify();
                                }
                                update::UpdateError::Other(ref msg)
                                    if msg == update::linux::system_package::BUSY_MESSAGE =>
                                {
                                    app.self_update.self_update_status = update::SelfUpdateStatus::Idle;
                                    app.push_toast(
                                        update::linux::system_package::BUSY_MESSAGE.to_string(),
                                        Vec::new(),
                                        TOAST_HOLD_MS * 2,
                                        cx,
                                    );
                                    cx.notify();
                                }
                                _ => {
                                    app.record_update_failure(manager_label, &err, cx);
                                }
                            });
                        }
                    }
                })
                .detach();
                return;
            }
        }

        if self.self_update.update_attempt_count >= 3
            && !self.self_update.quiet_retry
            && !self.offered_version_was_unsigned()
        {
            let releases_url = match &self.self_update.update_status {
                Some(update::checker::UpdateStatus::Available { url, .. }) => url.clone(),
                _ => "https://github.com/arthjean/paneflow/releases".to_string(),
            };
            self.push_toast(
                "Update keeps failing. Download manually from the releases page.".to_string(),
                vec![ToastAction::OpenReleasesPage(releases_url)],
                TOAST_HOLD_MS * 4,
                cx,
            );
            return;
        }

        let asset_url = match &self.self_update.update_status {
            Some(update::checker::UpdateStatus::Available {
                asset_url: Some(url),
                ..
            }) => url.clone(),
            Some(update::checker::UpdateStatus::Available { url, .. }) => {
                let url = url.clone();
                self.open_external_url(url, cx);
                return;
            }
            _ => return,
        };

        if !update::signature::has_embedded_key() {
            self.push_toast(
                "This build can't self-update (unsigned). Download the latest version from the releases page.".to_string(),
                vec![ToastAction::OpenReleasesPage(
                    "https://github.com/arthjean/paneflow/releases".to_string(),
                )],
                TOAST_HOLD_MS * 4,
                cx,
            );
            return;
        }

        let method = self.self_update.install_method.clone();
        if let update::install_method::InstallMethod::AppImage { source_path, .. } = &method {
            let source_path = source_path.clone();
            self.enter_downloading("appimage", cx);

            let asset_url_for_verify = asset_url.clone();
            cx.spawn(async move |this, cx| {
                let result = smol::unblock({
                    let source_path = source_path.clone();
                    let asset_url = asset_url_for_verify.clone();
                    move || update::linux::appimage::run_update(&source_path, &asset_url)
                })
                .await;

                match result {
                    Ok(updated_path) => {
                        let _ = this.update(cx, |app, cx| {
                            app.on_preinstall_success(cx);
                        });
                        cx.update(|cx| {
                            log::info!(
                                "self-update/appimage: pre-installed - restart pending at {}",
                                updated_path.display()
                            );
                            cx.set_restart_path(updated_path);
                        });
                    }
                    Err(err) => {
                        let _ = this.update(cx, |app, cx| {
                            app.record_update_failure("appimage", &err, cx);
                        });
                    }
                }
            })
            .detach();
            return;
        }

        let route_to_targz = matches!(&method, update::install_method::InstallMethod::TarGz { .. })
            || (unknown_install_uses_targz()
                && matches!(&method, update::install_method::InstallMethod::Unknown));
        if route_to_targz {
            if matches!(&method, update::install_method::InstallMethod::Unknown) {
                log::warn!(
                    "self-update: install method Unknown - downloading tar.gz release \
                     into $HOME/.local/paneflow.app/; the updated binary will be at a \
                     different path than the currently-running one."
                );
            }
            let url = asset_url.clone();
            self.enter_downloading("targz", cx);

            cx.spawn(async move |this, cx| {
                let result = smol::unblock(move || update::linux::targz::run_update(&url)).await;

                match result {
                    Ok(restart_path) => {
                        let _ = this.update(cx, |app, cx| {
                            app.on_preinstall_success(cx);
                        });
                        cx.update(|cx| {
                            log::info!(
                                "self-update/targz: pre-installed - restart pending at {}",
                                restart_path.display()
                            );
                            cx.set_restart_path(restart_path);
                        });
                    }
                    Err(err) => {
                        let _ = this.update(cx, |app, cx| {
                            app.record_update_failure("targz", &err, cx);
                        });
                    }
                }
            })
            .detach();
            return;
        }

        if let update::install_method::InstallMethod::WindowsMsi { install_path } = &method {
            let url = asset_url.clone();
            let install_path = install_path.clone();
            self.enter_downloading("msi", cx);

            cx.spawn(async move |this, cx| {
                let result =
                    smol::unblock(move || update::windows::msi::stage(&url, &install_path)).await;
                match result {
                    Ok(staged) => {
                        let _ = this.update(cx, |app, cx| {
                            log::info!(
                                "self-update/msi: staged - checking for unsaved changes before starting the relay"
                            );
                            app.self_update.staged_msi = Some(staged);
                            app.self_update.self_update_status =
                                update::SelfUpdateStatus::ReadyToRestart;
                            cx.notify();
                            app.request_update_restart(cx);
                        });
                    }
                    Err(err) => {
                        let _ = this.update(cx, |app, cx| {
                            app.record_update_failure("msi", &err, cx);
                        });
                    }
                }
            })
            .detach();
            return;
        }

        if let update::install_method::InstallMethod::AppBundle { bundle_path } = &method {
            let url = asset_url.clone();
            let bundle = bundle_path.clone();
            self.enter_downloading("dmg", cx);

            cx.spawn(async move |this, cx| {
                let result =
                    smol::unblock(move || update::macos::dmg::install(&url, &bundle)).await;
                match result {
                    Ok(restart_path) => {
                        let _ = this.update(cx, |app, cx| {
                            app.on_preinstall_success(cx);
                        });
                        cx.update(|cx| {
                            log::info!(
                                "self-update/dmg: pre-installed - restart pending at {}",
                                restart_path.display()
                            );
                            cx.set_restart_path(restart_path);
                        });
                    }
                    Err(err) => {
                        let _ = this.update(cx, |app, cx| {
                            app.record_update_failure("dmg", &err, cx);
                        });
                    }
                }
            })
            .detach();
            return;
        }

        let msg = anyhow::anyhow!(
            "Self-update dispatch did not handle install method {:?}. Download the new release manually from {asset_url}",
            method
        );
        self.record_update_failure("unsupported-dispatch", &msg, cx);
    }

    pub(crate) fn offered_version(&self) -> Option<&str> {
        match &self.self_update.update_status {
            Some(UpdateStatus::Available { version, .. }) => Some(version),
            _ => None,
        }
    }

    fn offered_version_was_unsigned(&self) -> bool {
        self.offered_version().is_some_and(|version| {
            self.self_update.version_refused_as_unsigned.as_deref() == Some(version)
        })
    }

    fn installs_updates_by_itself(&self) -> bool {
        use update::install_method::InstallMethod;
        match self.self_update.install_method {
            InstallMethod::AppImage { .. }
            | InstallMethod::TarGz { .. }
            | InstallMethod::AppBundle { .. } => true,
            InstallMethod::Unknown => unknown_install_uses_targz(),
            _ => false,
        }
    }

    fn retry_the_failed_update_quietly(&mut self, cx: &mut Context<Self>) {
        let state = &self.self_update;
        let retries_left = state
            .last_failure
            .as_ref()
            .is_some_and(|failure| state.quiet_retries < failure.automatic_retries());
        if !matches!(state.self_update_status, update::SelfUpdateStatus::Errored)
            || !retries_left
            || !self.installs_updates_by_itself()
        {
            return;
        }
        log::info!("self-update: trying the same release again");
        self.self_update.quiet_retries = self.self_update.quiet_retries.saturating_add(1);
        self.self_update.quiet_retry = true;
        self.kickoff_self_update_install(cx);
        if !self.self_update.self_update_status.is_busy() {
            self.self_update.quiet_retry = false;
        }
    }

    pub(crate) fn try_auto_kickoff_install(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            self.self_update.update_status,
            Some(update::checker::UpdateStatus::Available { .. })
        ) {
            return;
        }
        if !matches!(
            self.self_update.self_update_status,
            update::SelfUpdateStatus::Idle
        ) {
            return;
        }
        if self.self_update.update_attempt_count >= 3 {
            return;
        }
        if !self.installs_updates_by_itself() {
            log::debug!(
                "self-update/auto-kickoff: skipped (install_method={})",
                install_method_label(&self.self_update.install_method)
            );
            return;
        }

        log::info!(
            "self-update/auto-kickoff: starting background pre-install (install_method={})",
            install_method_label(&self.self_update.install_method)
        );
        self.kickoff_self_update_install(cx);
    }

    pub(crate) fn process_update_check(&mut self, cx: &mut Context<Self>) {
        let Some(incoming) = self
            .self_update
            .pending_update
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        self.report_manual_update_check(&incoming, cx);
        let installer_holds_artifact = matches!(
            self.self_update.self_update_status,
            update::SelfUpdateStatus::Downloading
                | update::SelfUpdateStatus::Installing
                | update::SelfUpdateStatus::ReadyToRestart
        );
        if !update::checker::should_replace_status(
            self.self_update.update_status.as_ref(),
            &incoming,
            self.self_update.dismissed_version.as_deref(),
            installer_holds_artifact,
        ) {
            if self.self_update.update_status.as_ref() == Some(&incoming) {
                self.retry_the_failed_update_quietly(cx);
            }
            return;
        }
        self.self_update.update_status = Some(incoming);
        self.self_update.self_update_status = update::SelfUpdateStatus::Idle;
        self.self_update.update_attempt_count = 0;
        self.self_update.quiet_retries = 0;
        cx.notify();
        self.try_auto_kickoff_install(cx);
    }

    #[cfg(target_os = "linux")]
    pub(in crate::app) fn schedule_coexistence_toast(
        install_method: &update::install_method::InstallMethod,
        cx: &mut Context<Self>,
    ) {
        if let Some(report) = update::migrations::detect_coexistent_install(install_method) {
            log::info!(
                "paneflow: coexistent install detected - running from {} (this install); other install at {} (installed via {})",
                report.running_path.display(),
                report.other_path.display(),
                report.other_method_label,
            );
            if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
                let marker_path = update::migrations::coexistence_marker_path(&home);
                if update::migrations::coexistence_toast_due(&marker_path) {
                    let message = format!(
                        "Two PaneFlow installs detected. Running from {} (this install); other install at {} (installed via {}). Remove the unused install to avoid version drift.",
                        report.running_path.display(),
                        report.other_path.display(),
                        report.other_method_label,
                    );
                    let actions = vec![crate::ToastAction::OpenReleasesPage(
                        "https://paneflow.dev/download#multiple-installs".to_string(),
                    )];
                    let hold_ms = crate::TOAST_HOLD_MS * 4;
                    cx.spawn(
                        async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                            smol::Timer::after(std::time::Duration::from_millis(1)).await;
                            let pushed = cx
                                .update(|cx| {
                                    this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                                        app.push_toast(message, actions, hold_ms, cx);
                                    })
                                })
                                .is_ok();
                            if pushed {
                                update::migrations::write_coexistence_marker(&marker_path);
                            }
                        },
                    )
                    .detach();
                }
            }
        }
    }

    pub(in crate::app) fn schedule_release_toast(cx: &mut Context<Self>) {
        if let Some(version) = update::release_notes::upgraded_version() {
            log::info!("paneflow: first launch on {version} - raising the release toast");
            cx.spawn(
                async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                    smol::Timer::after(std::time::Duration::from_millis(
                        crate::app::constants::RELEASE_TOAST_DELAY_MS,
                    ))
                    .await;
                    let _ = cx.update(|cx| {
                        this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                            app.show_release_notes_toast(&version, cx);
                        })
                    });
                },
            )
            .detach();
        }
    }
}

pub(crate) fn system_package_update_command(
    manager: Option<&update::install_method::PackageManager>,
    version: &str,
) -> String {
    match manager {
        Some(update::install_method::PackageManager::Apt) => {
            format!("sudo apt update && sudo apt install paneflow={version}-1")
        }
        Some(update::install_method::PackageManager::Dnf) => {
            format!("sudo dnf --refresh install paneflow-{version}")
        }
        Some(update::install_method::PackageManager::Zypper) => {
            format!(
                "sudo zypper --non-interactive --gpg-auto-import-keys refresh && sudo zypper --non-interactive install --no-recommends --force paneflow={version}"
            )
        }
        Some(update::install_method::PackageManager::RpmOstree) => "rpm-ostree upgrade".to_string(),
        Some(update::install_method::PackageManager::Other) | None => {
            "Update PaneFlow via your system's package manager".to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watchdog_outlives_the_longest_download_plus_install() {
        assert!(
            DOWNLOAD_WATCHDOG
                > update::verified_download::ASSET_TRANSFER.http.total
                    + update::LONGEST_PLATFORM_INSTALL
        );
    }

    #[test]
    fn a_manual_check_settles_on_every_final_status() {
        let available = UpdateStatus::Available {
            version: "9.0.0".to_string(),
            url: String::new(),
            asset_url: None,
            asset_format: None,
        };
        assert_eq!(
            settle_manual_check(&available),
            Some(ManualUpdateCheck::Available)
        );
        assert_eq!(
            settle_manual_check(&UpdateStatus::UpToDate),
            Some(ManualUpdateCheck::UpToDate)
        );
        assert_eq!(
            settle_manual_check(&UpdateStatus::Failed),
            Some(ManualUpdateCheck::Failed)
        );
        assert_eq!(settle_manual_check(&UpdateStatus::Checking), None);
    }

    fn release(version: &str) -> UpdateStatus {
        UpdateStatus::Available {
            version: version.to_string(),
            url: String::new(),
            asset_url: None,
            asset_format: None,
        }
    }

    fn msi() -> update::install_method::InstallMethod {
        update::install_method::InstallMethod::WindowsMsi {
            install_path: std::path::PathBuf::from("C:/Program Files/PaneFlow"),
        }
    }

    #[test]
    fn a_release_found_by_the_startup_check_raises_the_pill_without_a_manual_check() {
        let release = release("9.0.0");
        assert_eq!(
            resolve_update_pill(
                None,
                Some(&release),
                &update::SelfUpdateStatus::Idle,
                &msi()
            ),
            Some(UpdatePill::Available("9.0.0".to_string()))
        );
    }

    #[test]
    fn the_pill_follows_the_install_once_the_manual_check_is_consumed() {
        let release = release("9.0.0");
        let cases = [
            (
                update::SelfUpdateStatus::Downloading,
                UpdatePill::Downloading,
            ),
            (update::SelfUpdateStatus::Installing, UpdatePill::Installing),
            (
                update::SelfUpdateStatus::ReadyToRestart,
                UpdatePill::ReadyToRestart,
            ),
            (update::SelfUpdateStatus::Errored, UpdatePill::InstallFailed),
        ];
        for (install, expected) in cases {
            assert_eq!(
                resolve_update_pill(None, Some(&release), &install, &msi()),
                Some(expected)
            );
        }
    }

    #[test]
    fn a_manual_check_in_flight_or_settled_empty_overrides_a_known_release() {
        let release = release("9.0.0");
        let idle = update::SelfUpdateStatus::Idle;
        let cases = [
            (ManualUpdateCheck::Checking, Some(UpdatePill::Checking)),
            (ManualUpdateCheck::UpToDate, Some(UpdatePill::UpToDate)),
            (ManualUpdateCheck::Failed, Some(UpdatePill::CheckFailed)),
            (
                ManualUpdateCheck::Available,
                Some(UpdatePill::Available("9.0.0".to_string())),
            ),
        ];
        for (manual, expected) in cases {
            assert_eq!(
                resolve_update_pill(Some(manual), Some(&release), &idle, &msi()),
                expected
            );
        }
    }

    #[test]
    fn no_known_release_raises_no_pill() {
        let idle = update::SelfUpdateStatus::Idle;
        for status in [
            None,
            Some(UpdateStatus::UpToDate),
            Some(UpdateStatus::Failed),
        ] {
            assert_eq!(
                resolve_update_pill(None, status.as_ref(), &idle, &msi()),
                None
            );
        }
    }

    #[test]
    fn a_system_managed_install_raises_the_package_manager_hint() {
        use update::install_method::{InstallMethod, PackageManager};
        let release = release("9.0.0");
        let idle = update::SelfUpdateStatus::Idle;
        let cases = [
            (
                InstallMethod::SystemPackage {
                    manager: PackageManager::RpmOstree,
                },
                Some(UpdatePill::SystemManaged(SystemPackageKind::RpmOstree)),
            ),
            (
                InstallMethod::SystemPackage {
                    manager: PackageManager::Other,
                },
                Some(UpdatePill::SystemManaged(SystemPackageKind::Other)),
            ),
            (
                InstallMethod::SystemPackage {
                    manager: PackageManager::Apt,
                },
                Some(UpdatePill::Available("9.0.0".to_string())),
            ),
        ];
        for (method, expected) in cases {
            assert_eq!(
                resolve_update_pill(None, Some(&release), &idle, &method),
                expected
            );
        }
    }
}
