use super::*;

fn classify_ghostty_start_error(error: GhosttyStartError) -> TerminalBackendFailureDiagnostics {
    let GhosttyStartError::Initialization(error) = error;
    TerminalBackendFailureDiagnostics::new(
        TerminalBackendFailurePhase::Initialization,
        TerminalBackendFailureDiagnostics::GHOSTTY_INITIALIZATION_FAILED,
        raw_os_error_from_anyhow(&error),
    )
}

static BACKEND_START_FAILED_LOGGED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn claim_backend_failure_report(reported: &std::sync::atomic::AtomicBool) -> bool {
    !reported.swap(true, std::sync::atomic::Ordering::Relaxed)
}

fn backend_failure_level(reported: &std::sync::atomic::AtomicBool) -> log::Level {
    if claim_backend_failure_report(reported) {
        log::Level::Error
    } else {
        log::Level::Debug
    }
}

fn log_backend_diagnostics(terminal: &TerminalState) {
    let diagnostics = terminal.backend_diagnostics();
    log::info!(
        target: "paneflow::terminal::backend",
        "Terminal backend selected: {diagnostics}"
    );
}

fn spawn_error_message(failure: &TerminalBackendFailureDiagnostics) -> String {
    format!(
        "\x1b[1;31mError\x1b[0m: failed to start the terminal.\r\n\
         \r\n\
         Common causes:\r\n\
         \x20 \x20- PTY pool exhausted\r\n\
         \x20 \x20- Shell binary not found ($SHELL / default_shell)\r\n\
         \x20 \x20- Permission denied on /dev/ptmx\r\n\
         \r\n\
         \x1b[2mfailure_phase={} reason_code={} os_error={:?}\x1b[0m\r\n",
        failure.phase.as_str(),
        failure.reason_code,
        failure.os_error,
    )
}

fn resume_intent(
    host_link: &HostLinkState,
    recorded: SessionIntent,
    observed: Option<paneflow_config::schema::SessionGeneration>,
) -> Option<(SessionIntent, bool)> {
    match host_link {
        HostLinkState::Ended(end) => {
            let intent = end.intent(observed);
            Some((intent, intent == SessionIntent::Create))
        }
        HostLinkState::Unavailable(_) => Some((recorded, false)),
        HostLinkState::Attaching
        | HostLinkState::Attached
        | HostLinkState::CatchingUp
        | HostLinkState::Reconnecting
        | HostLinkState::WaitingForAnotherPane
        | HostLinkState::WaitingForTheSavedState(_) => None,
    }
}

fn restore_recovery(
    armed: bool,
    end: &host_link::HostLinkEnd,
    observed: Option<paneflow_config::schema::SessionGeneration>,
) -> Option<(SessionIntent, bool)> {
    if !armed {
        return None;
    }
    end.restore_recovery(observed)
}

const FOLLOW_AGAIN_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

enum AttachOutcome {
    Attached(Box<HostedAttachment>),
    Ended(HostLinkEnd, Option<FinalText>),
    Unavailable(String),
    MirrorFailed(GhosttyStartError),
    ShowsAnother(paneflow_config::schema::SessionId),
}

const HOST_LINK_TEXT: &str = "host-link-text";

fn host_link_button(
    id: &'static str,
    label: &'static str,
    ui: crate::theme::ColorPalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    use crate::settings::components::KeyboardStopExt as _;
    use crate::ui_primitives::{AccessibleControlExt as _, TooltipDelayExt as _};

    if crate::ui_primitives::interface_style::classic() {
        return crate::settings::components::secondary_button(id, label, ui, on_click);
    }
    crate::app::notifications::rounded_toast_button(id, label, ui)
        .keyboard_stop(gpui::px(13.))
        .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
        .on_activate(on_click)
}

impl TerminalView {
    pub(crate) fn suspend_remote(&mut self, cx: &mut Context<Self>) {
        if self.terminal.remote && self.terminal.mark_control_cut(true) {
            cx.notify();
        }
    }

    pub(crate) fn resume_remote(&mut self, cx: &mut Context<Self>) {
        if !self.terminal.remote {
            return;
        }
        self.terminal.mark_control_cut(false);
        match &self.terminal.host_link {
            HostLinkState::Attaching
            | HostLinkState::WaitingForAnotherPane
            | HostLinkState::WaitingForTheSavedState(_)
            | HostLinkState::Unavailable(_) => self.attach_remote_again(cx),
            HostLinkState::Ended(_) => {
                let shown = self.launches.shown;
                self.attach_remote_again_if(
                    move |launched| launched.runs || Some(launched.generation) > shown,
                    cx,
                );
            }
            HostLinkState::Attached | HostLinkState::CatchingUp | HostLinkState::Reconnecting => {}
        }
        cx.notify();
    }

    fn attach_remote_again_if(
        &mut self,
        worth_a_look: impl FnOnce(host_link::LaunchedProgram) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.remote_link.clone() else {
            return;
        };
        let (epoch, session) = (self.attach_epoch, self.terminal.session_id.clone());
        let asked = cx
            .background_executor()
            .spawn(async move { host_link::launched_at(link, &session) });
        cx.spawn(async move |view, cx| {
            if asked.await.is_some_and(worth_a_look) {
                let _ = view.update(cx, |view, cx| {
                    if view.attach_epoch == epoch {
                        view.attach_remote_again(cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn follow_remote_restart(&mut self, cx: &mut Context<Self>) {
        let shown = self.launches.shown;
        self.attach_remote_again_if(
            move |launched| launched.runs && Some(launched.generation) > shown,
            cx,
        );
    }

    pub(super) fn remote_ended(&self) -> bool {
        self.terminal.remote && matches!(self.terminal.host_link, HostLinkState::Ended(_))
    }

    pub(super) fn remote_missing(&self) -> bool {
        self.terminal.remote
            && matches!(&self.terminal.host_link, HostLinkState::Ended(end) if end.kind == host_link::HostLinkEndKind::Missing)
    }

    pub(crate) fn attach_remote(
        workspace_id: u64,
        surface_id: u64,
        session: paneflow_config::schema::SessionId,
        link: paneflow_wire::link::Link,
        declared: Option<crate::surface_ui::DeclaredType>,
        cx: &mut Context<Self>,
    ) -> Self {
        let profile = TerminalSurfaceProfile::Normal;
        let launch = HostedLaunch {
            shell: None,
            on_another_host: false,
            workspace_id,
            surface_id,
            profile,
            cwd: None,
            initial_size: None,
            user_env: None,
            confine_to: None,
            fallback_to: None,
            space_env: None,
            declared,
        };
        let (mut terminal, pending) = TerminalState::new_pending_with_shell_quoting(
            80,
            24,
            crate::terminal::types::ShellQuoting::Posix,
        );
        terminal.remote = true;
        terminal.session_id = session;
        let mut view = Self::from_terminal_state(launch, terminal, cx);
        view.session_intent = SessionIntent::Reattach;
        view.needs_initial_clear
            .store(false, std::sync::atomic::Ordering::Relaxed);
        view.remote_link = Some(link);
        view.begin_remote_attach(pending, cx);
        view
    }

    fn begin_remote_attach(
        &mut self,
        pending: crate::terminal::pty_session::PendingTerminalBackend,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.remote_link.clone() else {
            return;
        };
        self.attach_epoch = self.attach_epoch.wrapping_add(1);
        let epoch = self.attach_epoch;
        let session = self.terminal.session_id.clone();
        let ghostty = self.terminal.ghostty_session();
        let started_for = ghostty.clone();
        let max_scrollback = crate::config_snapshot::current(cx)
            .terminal
            .clone()
            .unwrap_or_default()
            .resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Normal);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let resolved = host_link::resolve_until_settled(
                session.clone(),
                async |_| {
                    let (link, session) = (link.clone(), session.clone());
                    let shown_in = started_for.clone();
                    smol::unblock(move || {
                        host_link::resolve_remote(link, session, &|| shown_in.was_shut_down())
                    })
                    .await
                },
                async |pause| Self::wait_before_retry(&this, epoch, pause, cx).await,
            )
            .await;
            let Some(resolved) = resolved.filter(|_| !started_for.was_shut_down()) else {
                return;
            };
            let outcome = executor
                .spawn(async move {
                    match resolved {
                        Ok(ResolveOutcome::Attached(hosted, stream)) => match ghostty
                            .start_attached(pending.ghostty, hosted.attachment.clone(), *stream)
                        {
                            Ok(()) => AttachOutcome::Attached(hosted),
                            Err(error) => AttachOutcome::MirrorFailed(error),
                        },
                        result => {
                            let _ = ghostty.start_display(pending.ghostty, max_scrollback);
                            match result {
                                Ok(ResolveOutcome::Ended(end, text)) => {
                                    AttachOutcome::Ended(end, text)
                                }
                                Ok(ResolveOutcome::Starting) => {
                                    AttachOutcome::Ended(HostLinkEnd::starting(), None)
                                }
                                Err(error) => AttachOutcome::Unavailable(format!(
                                    "Could not attach to the remote terminal: {error}"
                                )),
                                _ => unreachable!(),
                            }
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.attach_epoch != epoch {
                    started_for.shutdown();
                    return;
                }
                match outcome {
                    AttachOutcome::Attached(hosted) => {
                        view.launches.shown = Some(hosted.attachment.generation);
                        view.terminal.promote_hosted(*hosted);
                        if let Some(size) = view.recorded_window_size() {
                            view.terminal.notify_window_size(size);
                        }
                    }
                    AttachOutcome::Ended(end, text) => {
                        if let Some(text) = text
                            && text.available
                        {
                            view.terminal.write_output(text.text.as_bytes());
                        }
                        view.launches.shown = view.launches.shown.max(end.ended_generation());
                        view.terminal.mark_host_link(HostLinkState::Ended(end));
                        if view.remote_missing() {
                            cx.emit(TerminalEvent::RemoteSessionMissing);
                        }
                    }
                    AttachOutcome::Unavailable(message) => view
                        .terminal
                        .mark_host_link(HostLinkState::Unavailable(message)),
                    AttachOutcome::MirrorFailed(_) | AttachOutcome::ShowsAnother(_) => {
                        view.terminal.mark_host_link(HostLinkState::Unavailable(
                            "Could not restore the remote terminal.".into(),
                        ));
                    }
                }
                view.follow_restart(cx);
                view.follow_again_later(cx);
                cx.notify();
            });
        })
        .detach();
    }

    async fn wait_before_retry(
        this: &gpui::WeakEntity<Self>,
        epoch: u64,
        pause: host_link::RetryPause,
        cx: &mut gpui::AsyncApp,
    ) -> bool {
        let executor = cx.background_executor().clone();
        if !pause.quiet.is_zero() {
            executor.timer(pause.quiet).await;
        }
        let current = this
            .update(cx, |view, cx| {
                let current = view.attach_epoch == epoch;
                if current && pause.announce && view.terminal.host_link != pause.shown {
                    view.terminal.mark_host_link(pause.shown);
                    cx.notify();
                }
                current
            })
            .unwrap_or(false);
        if !current {
            return false;
        }
        if !pause.visible.is_zero() {
            executor.timer(pause.visible).await;
        }
        this.update(cx, |view, _| view.attach_epoch == epoch)
            .unwrap_or(false)
    }

    fn retry_remote_attach(&mut self, cx: &mut Context<Self>) {
        if matches!(self.terminal.host_link, HostLinkState::Unavailable(_)) {
            self.attach_remote_again(cx);
        }
    }

    fn attach_remote_again(&mut self, cx: &mut Context<Self>) {
        let (mut fresh, pending) = TerminalState::new_pending_with_shell_quoting(
            80,
            24,
            crate::terminal::types::ShellQuoting::Posix,
        );
        fresh.remote = true;
        fresh.session_id = self.terminal.session_id.clone();
        fresh.guard_typing_begun_in(&self.terminal);
        self.show_a_fresh_terminal(fresh, cx);
        self.begin_remote_attach(pending, cx);
        cx.notify();
    }

    pub(super) fn begin_hosted_attach(
        &mut self,
        intent: SessionIntent,
        params: crate::terminal::pty_session::SpawnParams,
        pending: crate::terminal::pty_session::PendingTerminalBackend,
        cx: &mut Context<Self>,
    ) {
        self.session_intent = intent;
        self.claims_when_attached = false;
        self.attach_started_at = std::time::Instant::now();
        self.exit_announced = false;
        self.exit_runtime = None;
        self.attach_epoch = self.attach_epoch.wrapping_add(1);
        let epoch = self.attach_epoch;
        let ghostty = self.terminal.ghostty_session();
        let ghostty_pending = pending.ghostty;
        let started_for = ghostty.clone();
        let stop_dock = Arc::clone(&self.stop_pending_dock_launch);
        let profile = params.profile;
        let config_dirs = self.launch.space_config_dirs(&params.env);
        let resume = self.pending_resume.take();
        let request = AttachRequest {
            intent,
            session: self.terminal.session_id.clone(),
            workspace: crate::workspace::durable_workspace_id(self.launch.workspace_id),
            params,
            appearance: crate::terminal::ghostty_session::current_host_appearance(),
            cell: self
                .recorded_window_size()
                .filter(|size| size.cell_width > 0 && size.cell_height > 0)
                .map(|size| paneflow_host::CellSize {
                    width: size.cell_width,
                    height: size.cell_height,
                }),
            resume,
            surface: self.surface_to_start_in(intent),
        };
        let spawn_rule = crate::workspace::SpawnCwd {
            cwd: None,
            confine_to: self
                .launch
                .saved_sandbox_folder()
                .filter(|folder| !folder.is_empty())
                .map(std::path::PathBuf::from)
                .or_else(|| self.launch.confine_to.clone()),
            fallback: self.launch.fallback_to.clone(),
        };
        let max_scrollback = crate::config_snapshot::current(cx)
            .terminal
            .clone()
            .unwrap_or_default()
            .resolved_scrollback_lines_for_profile(profile);
        let executor = cx.background_executor().clone();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                if request.resume.is_some() {
                    let now = std::time::Instant::now();
                    let slot = crate::terminal::program_resume::resume_pacer().reserve(now);
                    if slot > now {
                        executor.timer(slot - now).await;
                    }
                }
                let (request, dir_errors) = executor
                    .spawn(async move {
                        let dir_errors = crate::space_env::ensure_config_dirs(&config_dirs);
                        let mut request = request;
                        if spawn_rule.needs_resolving() {
                            let requested = request.params.cwd.clone();
                            request.params.cwd = crate::workspace::SpawnCwd {
                                cwd: Some(requested.clone()),
                                ..spawn_rule
                            }
                            .resolve(crate::workspace::CONFINE_TIMEOUT)
                            .unwrap_or(requested);
                        }
                        (request, dir_errors)
                    })
                    .await;
                let session = request.session.clone();
                let dock_is_closed = || stop_dock.load(std::sync::atomic::Ordering::Acquire);
                if dock_is_closed() {
                    return;
                }
                let resolved = host_link::resolve_until_settled(
                    request.session.clone(),
                    async |server| {
                        if dock_is_closed() {
                            return Err(host_link::HostLinkError::Stream(
                                paneflow_host::data_stream::StreamOpenError::Abandoned,
                            ));
                        }
                        let attempt = request.clone();
                        let shown_in = started_for.clone();
                        smol::unblock(move || {
                            host_link::resolve(attempt, server, &|| shown_in.was_shut_down())
                        })
                        .await
                    },
                    async |pause| {
                        !dock_is_closed() && Self::wait_before_retry(&this, epoch, pause, cx).await
                    },
                )
                .await;
                if dock_is_closed() {
                    smol::unblock(move || host_link::stop_closed_dock_session(session)).await;
                    return;
                }
                let Some(resolved) = resolved.filter(|_| !started_for.was_shut_down()) else {
                    return;
                };
                let outcome = executor
                    .spawn(async move {
                        match resolved {
                            Ok(ResolveOutcome::Attached(hosted, snapshot)) => {
                                match ghostty.start_attached(
                                    ghostty_pending,
                                    hosted.attachment.clone(),
                                    *snapshot,
                                ) {
                                    Ok(()) => AttachOutcome::Attached(hosted),
                                    Err(error) => AttachOutcome::MirrorFailed(error),
                                }
                            }
                            Ok(ResolveOutcome::Ended(end, final_text)) => {
                                let _ = ghostty.start_display(ghostty_pending, max_scrollback);
                                AttachOutcome::Ended(end, final_text)
                            }
                            Ok(ResolveOutcome::Starting) => {
                                let _ = ghostty.start_display(ghostty_pending, max_scrollback);
                                AttachOutcome::Ended(host_link::HostLinkEnd::starting(), None)
                            }
                            Ok(ResolveOutcome::ShowsAnother(shown)) => {
                                AttachOutcome::ShowsAnother(shown)
                            }
                            Err(error) => {
                                let _ = ghostty.start_display(ghostty_pending, max_scrollback);
                                log::log!(
                                    target: "paneflow::terminal::backend",
                                    backend_failure_level(&BACKEND_START_FAILED_LOGGED),
                                    "hosted session resolution failed: {error}"
                                );
                                AttachOutcome::Unavailable(error.user_message())
                            }
                        }
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if dock_is_closed() {
                        return;
                    }
                    if view.attach_epoch != epoch {
                        started_for.shutdown();
                        return;
                    }
                    let recover = std::mem::take(&mut view.recover_on_restore);
                    for error in dir_errors {
                        cx.emit(TerminalEvent::Notice(error));
                    }
                    cx.emit(TerminalEvent::HostLinkResolved);
                    match outcome {
                        AttachOutcome::ShowsAnother(shown) => {
                            view.follow_session(shown, cx);
                            return;
                        }
                        AttachOutcome::Attached(hosted) => {
                            view.launches.shown = Some(hosted.attachment.generation);
                            view.replaces_its_session = false;
                            if std::mem::take(&mut view.follows_the_layout) {
                                view.launch.cwd = Some(hosted.cwd.clone().into());
                            }
                            view.launch.keep_sandbox(hosted.sandbox.as_ref());
                            view.saved_scrollback = None;
                            view.needs_initial_clear
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                            let attempt = hosted.resume_attempt.clone();
                            view.program_resume_attached(attempt.as_ref(), cx);
                            view.terminal.promote_hosted(*hosted);
                            if let Some(size) = view.recorded_window_size() {
                                view.terminal.notify_window_size(size);
                            }
                            if std::mem::take(&mut view.claims_when_attached) {
                                view.claim_terminal();
                            }
                        }
                        AttachOutcome::Ended(end, final_text) => {
                            view.launch.keep_sandbox(end.sandbox());
                            view.launches.shown = view.launches.shown.max(end.ended_generation());
                            match final_text {
                                Some(final_text)
                                    if final_text.available && !final_text.text.is_empty() =>
                                {
                                    view.saved_scrollback = None;
                                    view.terminal.write_output(final_text.text.as_bytes());
                                }
                                _ => view.restore_saved_scrollback(),
                            }
                            view.needs_initial_clear
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                            view.plan_program_resume(recover, &end, cx);
                            let recovery = restore_recovery(
                                recover,
                                &end,
                                view.terminal.hosted.as_ref().map(|hosted| hosted.generation),
                            );
                            view.terminal.mark_host_link(HostLinkState::Ended(end));
                            if let Some((intent, fresh_identity)) = recovery {
                                view.pending_resume = view.resume_request_for(intent);
                                view.start_hosted_session(intent, fresh_identity, cx);
                            }
                        }
                        AttachOutcome::Unavailable(message) => {
                            view.restore_saved_scrollback();
                            view.needs_initial_clear
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                            view.terminal
                                .mark_host_link(HostLinkState::Unavailable(message));
                        }
                        AttachOutcome::MirrorFailed(error) => {
                            let failure = classify_ghostty_start_error(error);
                            log::log!(
                                target: "paneflow::terminal::backend",
                                backend_failure_level(&BACKEND_START_FAILED_LOGGED),
                                "hosted terminal mirror failed: failure_phase={} reason_code={} os_error={:?}",
                                failure.phase.as_str(),
                                failure.reason_code,
                                failure.os_error,
                            );
                            view.needs_initial_clear
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                            let message = spawn_error_message(&failure);
                            view.terminal.report_spawn_failure(failure, &message);
                            view.saved_scrollback = None;
                            if view.terminal.has_backend_events() {
                                view.pump_epoch = view.pump_epoch.wrapping_add(1);
                                let epoch = view.pump_epoch;
                                spawn_event_pump_task(
                                    view.terminal.take_backend_events(),
                                    epoch,
                                    cx,
                                );
                            }
                            view.terminal.mark_host_link(HostLinkState::Unavailable(
                                "The terminal state could not be restored from the local host."
                                    .to_string(),
                            ));
                        }
                    }
                    log_backend_diagnostics(&view.terminal);
                    view.follow_restart(cx);
                    view.follow_again_later(cx);
                    cx.notify();
                });
                if dock_is_closed() {
                    smol::unblock(move || host_link::stop_closed_dock_session(session)).await;
                }
            },
        )
        .detach();
    }

    fn surface_to_start_in(&self, intent: SessionIntent) -> Option<u64> {
        let named = match intent {
            SessionIntent::Create => self.replaces_its_session,
            SessionIntent::Restart { .. } => !self.outside_the_layout,
            SessionIntent::Reattach => false,
        };
        named.then_some(self.launch.surface_id)
    }

    pub(crate) fn recover_when_restored(&mut self) {
        self.recover_on_restore = true;
    }

    pub(crate) fn resume_hosted_session(&mut self, cx: &mut Context<Self>) {
        if self.terminal.remote {
            self.retry_remote_attach(cx);
            return;
        }
        let Some((intent, fresh_identity)) = self.plan_user_restart(cx) else {
            return;
        };
        self.start_hosted_session(intent, fresh_identity, cx);
        self.claims_when_attached = true;
    }

    pub(super) fn plan_user_restart(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(SessionIntent, bool)> {
        if self.terminal.remote {
            return None;
        }
        let observed = self
            .terminal
            .hosted
            .as_ref()
            .map(|hosted| hosted.generation);
        let (intent, fresh_identity) =
            resume_intent(&self.terminal.host_link, self.session_intent, observed)?;
        if let HostLinkState::Ended(end) = &self.terminal.host_link {
            let end = end.clone();
            self.plan_program_resume(true, &end, cx);
            if let Some(request) = self.resume_request_for(intent) {
                self.pending_resume = Some(request);
            }
        }
        Some((intent, fresh_identity))
    }

    pub(crate) fn launched_under(&self, root: &std::path::Path) -> bool {
        let reported = self
            .terminal
            .current_cwd
            .as_deref()
            .is_some_and(|cwd| std::path::Path::new(cwd).starts_with(root));
        reported
            || self
                .launch
                .confine_to
                .as_deref()
                .or(self.launch.cwd.as_deref())
                .is_some_and(|cwd| cwd.starts_with(root))
    }

    pub(crate) fn relaunch_in(&mut self, cwd: std::path::PathBuf, cx: &mut Context<Self>) {
        if self.terminal.remote {
            return;
        }
        self.launch.cwd = Some(cwd);
        self.launch.confine_to = None;
        self.launch.fallback_to = None;
        self.relaunch_pending = true;
        self.relaunch_when_ended(cx);
    }

    pub(crate) fn follow_session(
        &mut self,
        session: paneflow_config::schema::SessionId,
        cx: &mut Context<Self>,
    ) {
        if self.terminal.remote || self.terminal.session_id == session {
            return;
        }
        #[cfg(test)]
        if cx.has_global::<DisplayOnlyTerminals>() {
            return;
        }
        self.terminal.session_id = session;
        self.launches = Launches::default();
        self.deferred_launch = None;
        self.relaunch_pending = false;
        self.pending_resume = None;
        self.saved_scrollback = None;
        self.replaces_its_session = false;
        self.shows_an_earlier_session = true;
        self.follows_the_layout = true;
        self.launch.confine_to = None;
        self.launch.fallback_to = None;
        self.launch.forget_sandbox_folder();
        self.start_hosted_session(SessionIntent::Reattach, false, cx);
    }

    pub(super) fn relaunch_when_ended(&mut self, cx: &mut Context<Self>) {
        if self.relaunch_pending && matches!(self.terminal.host_link, HostLinkState::Ended(_)) {
            self.relaunch_pending = false;
            self.launch.forget_sandbox_folder();
            self.shows_an_earlier_session = false;
            self.start_hosted_session(SessionIntent::Create, true, cx);
        }
    }

    pub(crate) fn note_launch(
        &mut self,
        launched: host_link::LaunchedProgram,
        may_have_changed: bool,
        cx: &mut Context<Self>,
    ) {
        if may_have_changed {
            self.launches.followed = None;
            self.launches.tried_again = false;
        }
        if self
            .launches
            .known
            .is_none_or(|known| known.generation <= launched.generation)
        {
            self.launches.known = Some(launched);
        }
        self.follow_restart(cx);
    }

    pub(super) fn follow_restart(&mut self, cx: &mut Context<Self>) {
        if self.relaunch_pending {
            return;
        }
        #[cfg(test)]
        if !self.terminal.remote && cx.has_global::<DisplayOnlyTerminals>() {
            return;
        }
        let known = self.launches.known;
        let launched = match &self.terminal.host_link {
            HostLinkState::Ended(end) => match end.kind {
                host_link::HostLinkEndKind::Restarted { generation } => {
                    known.map(|known| known.generation).max(Some(generation))
                }
                _ => known.map(|known| known.generation),
            },
            HostLinkState::Unavailable(_) => known
                .filter(|known| known.runs || self.session_intent == SessionIntent::Reattach)
                .map(|known| known.generation),
            _ => None,
        };
        if launched <= self.launches.shown.max(self.launches.followed) {
            return;
        }
        self.launches.followed = launched;
        self.pending_resume = None;
        self.drop_pointer_gestures();
        if self.terminal.remote {
            self.attach_remote_again(cx);
        } else {
            self.start_hosted_session(SessionIntent::Reattach, false, cx);
        }
    }

    fn follow_again_later(&mut self, cx: &mut Context<Self>) {
        let unanswered = matches!(
            self.terminal.host_link,
            HostLinkState::Ended(_) | HostLinkState::Unavailable(_)
        ) && self.launches.followed > self.launches.shown;
        if !unanswered || std::mem::replace(&mut self.launches.tried_again, true) {
            return;
        }
        let epoch = self.attach_epoch;
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(FOLLOW_AGAIN_AFTER).await;
            let _ = view.update(cx, |view, cx| {
                if view.attach_epoch == epoch {
                    view.launches.followed = None;
                    view.follow_restart(cx);
                }
            });
        })
        .detach();
    }

    fn drop_pointer_gestures(&mut self) {
        self.selecting = false;
        self.scrollbar_drag = None;
        self.scrollbar_paging = None;
        self.mouse_down_link = None;
        self.mouse_down_cell = None;
        self.file_drag_press = None;
        self.mouse_down_address = None;
    }

    pub(super) fn start_hosted_session(
        &mut self,
        intent: SessionIntent,
        fresh_identity: bool,
        cx: &mut Context<Self>,
    ) {
        if self.terminal.remote {
            return;
        }
        if intent == SessionIntent::Create && self.shows_an_earlier_session {
            self.launch.refuse_a_sandbox_without_a_known_folder();
        }
        if fresh_identity {
            self.launches = Launches::default();
            self.replaces_its_session = !self.outside_the_layout;
        }
        let surface_id = self.launch.surface_id;
        let (params, shell_notice) = self.launch.spawn_params(
            self.server_workspace,
            surface_id,
            &crate::config_snapshot::current(cx),
        );
        let (mut fresh, pending) = TerminalState::new_pending_with_shell_quoting(
            params.cols,
            params.rows,
            params.shell_quoting,
        );
        fresh.pending_host_notices.extend(shell_notice);
        fresh.session_id = if fresh_identity {
            paneflow_config::schema::SessionId::new()
        } else {
            self.terminal.session_id.clone()
        };
        self.show_a_fresh_terminal(fresh, cx);
        self.begin_hosted_attach(intent, params, pending, cx);
        cx.notify();
    }

    fn show_a_fresh_terminal(&mut self, mut fresh: TerminalState, cx: &mut Context<Self>) {
        fresh.osc52_policy = self.terminal.osc52_policy;
        fresh.on_another_host = self.terminal.on_another_host;
        fresh.custom_name = self.terminal.custom_name.take();
        fresh.font_size_override = self.terminal.font_size_override;
        fresh.detected_agent = self.terminal.detected_agent;
        fresh.set_terminal_focused(self.was_focused);
        fresh.is_at(self.server_workspace, self.launch.surface_id);
        let previous = std::mem::replace(&mut self.terminal, fresh);
        drop(previous);
        self.needs_initial_clear
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.pump_epoch = self.pump_epoch.wrapping_add(1);
        let epoch = self.pump_epoch;
        spawn_event_pump_task(self.terminal.take_backend_events(), epoch, cx);
    }

    fn host_link_notice(&self) -> Option<(String, Option<&'static str>, Option<&'static str>)> {
        Some(match &self.terminal.host_link {
            HostLinkState::Attaching | HostLinkState::Attached => return None,
            HostLinkState::WaitingForAnotherPane => (
                "Waiting for another pane to finish starting".into(),
                None,
                None,
            ),
            HostLinkState::WaitingForTheSavedState(why) => (why.clone(), None, None),
            HostLinkState::CatchingUp => ("Catching up with the program".into(), None, None),
            HostLinkState::Reconnecting if self.terminal.remote => {
                ("Reconnecting".into(), None, None)
            }
            HostLinkState::Ended(end) if self.terminal.remote && end.access_was_removed() => {
                (end.detail.clone(), None, None)
            }
            HostLinkState::Ended(_) if self.terminal.remote => {
                ("Remote session ended".into(), None, None)
            }
            HostLinkState::Reconnecting => {
                ("Reconnecting to the local host".to_string(), None, None)
            }
            HostLinkState::Ended(end) => (
                end.detail.clone(),
                end.action_label(),
                end.secondary_action_label(),
            ),
            HostLinkState::Unavailable(message) => (message.clone(), Some("Retry"), None),
        })
    }

    pub(super) fn render_host_link_bar(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (text, action, secondary) = self.host_link_notice()?;
        let wraps = match &self.terminal.host_link {
            HostLinkState::Ended(end) => end.access_was_removed(),
            HostLinkState::WaitingForTheSavedState(_) => true,
            _ => false,
        };

        let glass = crate::config_snapshot::current(cx).glass_panes_enabled();
        let (left, right, vertical) = crate::app::notifications::toast_padding(action.is_some());
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui::px(10.0))
            .pl(gpui::px(left))
            .pr(gpui::px(right))
            .py(gpui::px(vertical))
            .child(
                div()
                    .min_w_0()
                    .text_size(gpui::px(12.5))
                    .when(wraps, |text| text.text_center())
                    .when(!wraps, |text| text.truncate())
                    .debug_selector(|| HOST_LINK_TEXT.into())
                    .child(text),
            );
        if let Some(label) = action {
            bar = bar.child(host_link_button(
                "host-link-action",
                label,
                ui,
                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                    this.resume_hosted_session(cx);
                }),
            ));
        }
        if let Some(label) = secondary {
            bar = bar.child(
                host_link_button(
                    "host-link-secondary-action",
                    label,
                    ui,
                    cx.listener(|_, _: &gpui::ClickEvent, _, _| {
                        crate::app::server_restart::notify(
                            crate::app::server_restart::Outdated::IncompatibleHost,
                        );
                    }),
                )
                .debug_selector(|| "host-link-secondary-action".into()),
            );
        }

        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .pb(gpui::px(10.0))
                .child(
                    crate::app::notifications::toast_surface(
                        div()
                            .id("host-link-bar")
                            .debug_selector(|| "host-link-bar".into())
                            .min_w_0()
                            .max_w(gpui::px(420.0)),
                        ui,
                        glass,
                    )
                    .child(bar),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn remote_terminals_keep_colliding_surfaces_on_their_own_links(cx: &mut gpui::TestAppContext) {
        use paneflow_wire::link::{Link, LinkHello};
        use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
        use serde_json::json;
        use std::time::{Duration, Instant};
        use std::{
            io,
            sync::atomic::{AtomicUsize, Ordering},
        };

        struct Tunnel {
            peer: paneflow_wire::Peer,
            reader: Mutex<RecvHalf>,
            writer: Mutex<SendHalf>,
        }

        impl RemoteStream for Tunnel {
            fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
                self.reader
                    .lock()
                    .unwrap()
                    .recv(buffer, Instant::now() + timeout)
            }

            fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
                self.writer.lock().unwrap().send_all(payload, timeout)
            }

            fn break_off(&self) {
                self.peer.break_off();
            }
        }

        struct Remote {
            _server: crate::test_server::TestServer,
            _home: tempfile::TempDir,
            link: Link,
            ids: (u64, u64),
            session: paneflow_config::schema::SessionId,
            opens: Arc<AtomicUsize>,
        }
        cx.executor().allow_parking();
        let wait = Duration::from_secs(30);
        let start = || {
            let home = tempfile::tempdir().unwrap();
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            std::fs::write(
                home.path().join("paneflow.json"),
                json!({"default_shell": shell, "shell_integration": false}).to_string(),
            )
            .unwrap();
            let server = crate::test_server::TestServer::start(home.path());
            let path = server.endpoint.clone();
            let opens = Arc::new(AtomicUsize::new(0));
            let count = opens.clone();
            let endpoint = paneflow_wire::Endpoint::remote("lab", move |timeout| {
                let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
                count.fetch_add(1, Ordering::Relaxed);
                let peer = duplex.peer();
                let (reader, writer) = duplex.split();
                Ok(Tunnel {
                    peer,
                    reader: Mutex::new(reader),
                    writer: Mutex::new(writer),
                })
            })
            .unwrap();
            let link = Link::open(
                endpoint,
                LinkHello::new("app", host_link::CLIENT_NAME, env!("CARGO_PKG_VERSION")),
                |_, _| {},
            )
            .unwrap();
            let call = |method, params| link.call(method, params, wait).unwrap();
            call("workspace.attach_all", json!({}));
            call(
                "workspace.create",
                json!({"name":"remote","cwd":home.path()}),
            );
            let workspace = call("workspace.list", json!({}))["workspaces"][0]["workspace_id"]
                .as_u64()
                .unwrap();
            let deadline = Instant::now() + wait;
            let surface = loop {
                let view = call("workspace.view", json!({"workspace_id":workspace}));
                let surface = &view["tabs"][0]["panes"][0]["surface"];
                if surface["session"].is_string() {
                    break surface.clone();
                }
                assert!(Instant::now() < deadline, "{view}");
                std::thread::sleep(Duration::from_millis(25));
            };
            let session: paneflow_config::schema::SessionId =
                serde_json::from_value(surface["session"].clone()).unwrap();
            let ids = (workspace, surface["surface_id"].as_u64().unwrap());
            Remote {
                _server: server,
                _home: home,
                link,
                ids,
                session,
                opens,
            }
        };
        let a = start();
        let b = start();
        assert_eq!(a.ids, b.ids);
        let (workspace, surface) = a.ids;
        let views = [&a, &b].map(|server| {
            cx.new(|cx| {
                TerminalView::attach_existing(
                    workspace,
                    None,
                    None,
                    server.session.clone(),
                    Some((surface, server.link.clone())),
                    cx,
                )
            })
        });
        let deadline = Instant::now() + wait;
        loop {
            cx.run_until_parked();
            let states = views
                .each_ref()
                .map(|view| view.read_with(cx, |v, _| v.terminal.host_link.clone()));
            if states.iter().all(|s| *s == HostLinkState::Attached) {
                break;
            }
            assert!(Instant::now() < deadline, "{states:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
        let labels = ["PF_FIRST", "PF_SECOND"];
        for (view, label) in views.iter().zip(labels) {
            view.update(cx, |v, _| {
                assert!(v.terminal.hosted_stop_target().is_none());
                assert!(v.terminal.current_cwd.is_none());
                v.commit_text(&format!("echo {label}"));
                v.write_text("\r").unwrap();
            });
        }
        let deadline = Instant::now() + wait;
        loop {
            cx.run_until_parked();
            let texts = views.each_ref().map(|view| {
                view.read_with(cx, |v, _| {
                    v.terminal
                        .session_backend()
                        .select_all_text()
                        .unwrap_or_default()
                })
            });
            if texts
                .iter()
                .zip(labels)
                .all(|(text, label)| text.lines().any(|line| line.trim() == label))
            {
                assert!(!texts[0].contains(labels[1]) && !texts[1].contains(labels[0]));
                break;
            }
            assert!(Instant::now() < deadline, "{texts:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
        let missing = cx.new(|cx| {
            TerminalView::attach_existing(
                workspace,
                None,
                None,
                b.session.clone(),
                Some((surface, a.link.clone())),
                cx,
            )
        });
        let notified = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = notified.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&missing, move |_, event: &TerminalEvent, _| {
                if matches!(event, TerminalEvent::RemoteSessionMissing) {
                    seen.set(true);
                }
            })
        });
        let deadline = Instant::now() + wait;
        while !notified.get() {
            assert!(
                Instant::now() < deadline,
                "nothing says the session is missing"
            );
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        missing.update(cx, |v, cx| {
            v.resume_hosted_session(cx);
            assert!(v.remote_missing());
        });
        drop((missing, views));
        cx.run_until_parked();
        for server in [&a, &b] {
            assert_eq!(
                server.opens.load(Ordering::Relaxed),
                2,
                "one control and one data stream"
            );
        }
        a.link.close();
        b.link.close();
    }

    #[cfg(windows)]
    struct SavedSandboxedPane {
        root: tempfile::TempDir,
        host: Arc<paneflow_host::SessionHost>,
        server: paneflow_host::ServerHandle,
        view: gpui::Entity<TerminalView>,
    }

    #[cfg(windows)]
    impl SavedSandboxedPane {
        fn restore(reported: &str, cx: &mut gpui::TestAppContext) -> Self {
            use paneflow_config::schema::{
                SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SANDBOX_REQUEST_PANEFLOW, SessionId,
            };
            cx.executor().allow_parking();
            let root = tempfile::tempdir().unwrap();
            for folder in ["home", "worktree/src", "repository"] {
                std::fs::create_dir_all(root.path().join(folder)).unwrap();
            }
            let home = root.path().join("home");
            std::fs::write(
                home.join("paneflow.json"),
                r#"{"default_shell": "cmd.exe", "shell_integration": false}"#,
            )
            .unwrap();
            unsafe {
                std::env::set_var(paneflow_home::HOME_ENV, &home);
            }
            let endpoint = paneflow_home::host_endpoint_path(&home);
            let host =
                paneflow_host::SessionHost::open(&home, &endpoint, Default::default()).unwrap();
            host.use_sandbox_helper(std::env::var_os("ComSpec").unwrap().into());
            let server = paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
            let saved = std::collections::HashMap::from([
                (
                    SANDBOX_REQUEST_ENV.to_string(),
                    SANDBOX_REQUEST_PANEFLOW.to_string(),
                ),
                (
                    SANDBOX_FOLDER_ENV.to_string(),
                    real(&root.path().join("worktree")).display().to_string(),
                ),
            ]);
            let reported = root.path().join(reported);
            let view = cx.new(|cx| {
                let mut view = TerminalView::attach_restored(
                    1,
                    Some(reported),
                    Some(saved),
                    SessionId::new(),
                    cx,
                );
                view.recover_when_restored();
                view
            });
            Self {
                root,
                host,
                server,
                view,
            }
        }

        fn launched(&self, count: usize, cx: &mut gpui::TestAppContext) -> std::path::PathBuf {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                cx.run_until_parked();
                let mut known = self.host.list(None);
                known.sort_by_key(|summary| summary.manifest.created_at_ms);
                let link = self
                    .view
                    .read_with(cx, |view, _| view.terminal.host_link.clone());
                assert!(
                    !matches!(link, HostLinkState::Unavailable(_)),
                    "the pane does not come back: {link:?}"
                );
                if known.len() == count && link == HostLinkState::Attached {
                    let launched = known.pop().unwrap().manifest;
                    assert!(launched.launch.sandbox, "the pane left its sandbox");
                    return real(std::path::Path::new(&launched.cwd));
                }
                assert!(std::time::Instant::now() < deadline, "{link:?}: {known:?}");
                std::thread::sleep(std::time::Duration::from_millis(25));
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(25));
            }
        }

        fn folder(&self, name: &str) -> std::path::PathBuf {
            real(&self.root.path().join(name))
        }

        fn close(self, cx: &mut gpui::TestAppContext) {
            drop(self.view);
            cx.run_until_parked();
            let _ = self.host.request_shutdown(true);
            self.server.stop().unwrap();
        }
    }

    #[cfg(windows)]
    fn real(folder: &std::path::Path) -> std::path::PathBuf {
        paneflow_launch::cwd::strip_verbatim_prefix(folder.canonicalize().unwrap())
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_saved_sandboxed_pane_ignores_a_reported_folder_outside_its_own(
        cx: &mut gpui::TestAppContext,
    ) {
        for (reported, expected) in [("repository", "worktree"), ("worktree/src", "worktree/src")] {
            let pane = SavedSandboxedPane::restore(reported, cx);
            assert_eq!(pane.launched(1, cx), pane.folder(expected));
            pane.close(cx);
        }
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_sandboxed_pane_moves_to_the_repository_when_the_user_removes_its_worktree(
        cx: &mut gpui::TestAppContext,
    ) {
        let pane = SavedSandboxedPane::restore("worktree", cx);
        pane.launched(1, cx);
        let repository = pane.folder("repository");
        pane.view
            .update(cx, |view, cx| view.relaunch_in(repository.clone(), cx));
        let session = pane
            .view
            .read_with(cx, |view, _| view.terminal.session_id.clone());
        pane.host.stop(&session, None).unwrap();
        assert_eq!(pane.launched(2, cx), repository);
        pane.close(cx);
    }

    #[gpui::test]
    fn a_new_and_a_restored_pane_attach_while_another_pane_is_slow_to_start(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::layout_pins::ran_in_its_own_home;
        if !ran_in_its_own_home(
            a_new_and_a_restored_pane_attach_while_another_pane_is_slow_to_start,
        ) {
            let (while_starting, _) = attach_beside_a_slow_pane(Arrival::KnownWindow, cx);
            assert_eq!(
                while_starting,
                [HostLinkState::Attached, HostLinkState::Attached]
            );
        }
    }

    #[gpui::test]
    fn the_panes_of_a_window_opened_while_a_pane_is_slow_to_start_attach_once_it_has(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::layout_pins::ran_in_its_own_home;
        if !ran_in_its_own_home(
            the_panes_of_a_window_opened_while_a_pane_is_slow_to_start_attach_once_it_has,
        ) {
            let (while_starting, once_started) = attach_beside_a_slow_pane(Arrival::NewWindow, cx);
            assert_eq!(
                while_starting,
                [
                    HostLinkState::WaitingForAnotherPane,
                    HostLinkState::WaitingForAnotherPane
                ]
            );
            assert_eq!(
                once_started,
                [HostLinkState::Attached, HostLinkState::Attached]
            );
        }
    }

    #[gpui::test]
    fn remote_panes_reached_through_one_process_per_connection_attach_once_a_slow_pane_has_started(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::layout_pins::ran_in_its_own_home;
        if !ran_in_its_own_home(
            remote_panes_reached_through_one_process_per_connection_attach_once_a_slow_pane_has_started,
        ) {
            let (while_starting, once_started) =
                attach_beside_a_slow_pane(Arrival::OneProcessPerConnection, cx);
            assert_eq!(
                while_starting,
                [
                    HostLinkState::WaitingForAnotherPane,
                    HostLinkState::WaitingForAnotherPane
                ]
            );
            assert_eq!(
                once_started,
                [HostLinkState::Attached, HostLinkState::Attached]
            );
        }
    }

    #[gpui::test]
    fn a_remote_pane_told_of_a_launch_while_it_asks_looks_again_then_waits_for_news(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let server = crate::test_server::TestServer::start(home.path());
        let session = paneflow_config::schema::SessionId::new();
        let link = relayed_link(&server.endpoint, Arc::new(AtomicBool::new(false)));
        let started = host_link::LaunchedProgram {
            generation: paneflow_config::schema::SessionGeneration::FIRST,
            runs: true,
        };
        let view = cx.new(|cx| {
            let mut view = TerminalView::attach_existing(
                1,
                None,
                None,
                session.clone(),
                Some((1, link.clone())),
                cx,
            );
            view.note_launch(started, true, cx);
            assert_eq!(view.terminal.host_link, HostLinkState::Attaching);
            view
        });
        let quiet = |cx: &mut gpui::TestAppContext| {
            let answered = |cx: &mut gpui::TestAppContext| {
                let deadline = std::time::Instant::now() + Duration::from_secs(60);
                loop {
                    cx.run_until_parked();
                    let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
                    if shown != HostLinkState::Attaching {
                        return shown;
                    }
                    assert!(std::time::Instant::now() < deadline, "no answer came");
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            for _ in 0..25 {
                answered(cx);
                cx.executor().advance_clock(FOLLOW_AGAIN_AFTER);
                std::thread::sleep(Duration::from_millis(20));
            }
            let shown = answered(cx);
            (
                view.read_with(cx, |view, _| view.attaches_for_test()),
                shown,
            )
        };
        let (attaches, shown) = quiet(cx);
        assert!(matches!(shown, HostLinkState::Ended(_)), "{shown:?}");
        assert_eq!(
            attaches, 3,
            "one attach, one for the news, and one five seconds later"
        );
        assert_eq!(quiet(cx).0, attaches, "it asks again without news");

        server
            .host()
            .create(paneflow_host::CreateSession {
                session: Some(session),
                shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
                cwd: Some(home.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        view.update(cx, |view, cx| view.note_launch(started, true, cx));
        assert_eq!(quiet(cx), (attaches + 1, HostLinkState::Attached));
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        link.close();
        let _ = server.host().request_shutdown(true);
        server.stop();
    }

    #[gpui::test]
    fn a_remote_pane_opened_while_its_program_starts_attaches_once_it_runs(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let server = crate::test_server::TestServer::start(home.path());
        let session = paneflow_config::schema::SessionId::new();
        let link = relayed_link(&server.endpoint, Arc::new(AtomicBool::new(false)));
        let request = paneflow_host::CreateSession {
            session: Some(session.clone()),
            shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
            cwd: Some(home.path().display().to_string()),
            env: [("PANEFLOW_TEST_SPAWN_DELAY_MS".into(), "1500".into())].into(),
            ..Default::default()
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        let view = std::thread::scope(|scope| {
            let starting = scope.spawn(|| server.host().create(request));
            while !server
                .host()
                .inspect(&session)
                .is_ok_and(|known| known.pending_launch)
            {
                assert!(Instant::now() < deadline, "the launch never began");
                std::thread::sleep(Duration::from_millis(5));
            }
            let view = cx.new(|cx| {
                TerminalView::attach_existing(
                    1,
                    None,
                    None,
                    session.clone(),
                    Some((1, link.clone())),
                    cx,
                )
            });
            loop {
                cx.run_until_parked();
                let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
                assert!(!matches!(shown, HostLinkState::Ended(_)), "{shown:?}");
                if shown == HostLinkState::Attached {
                    break;
                }
                assert!(Instant::now() < deadline, "{shown:?}");
                std::thread::sleep(Duration::from_millis(20));
                cx.executor().advance_clock(Duration::from_millis(20));
            }
            starting.join().unwrap().unwrap();
            view
        });
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        link.close();
        let _ = server.host().request_shutdown(true);
        server.stop();
    }

    #[gpui::test]
    fn a_remote_pane_that_could_not_attach_attaches_on_retry(cx: &mut gpui::TestAppContext) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let server = crate::test_server::TestServer::start(home.path());
        let session = server
            .host()
            .create(paneflow_host::CreateSession {
                shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
                cwd: Some(home.path().display().to_string()),
                ..Default::default()
            })
            .unwrap()
            .manifest
            .session;
        let cut = Arc::new(AtomicBool::new(false));
        let link = relayed_link(&server.endpoint, Arc::clone(&cut));
        cut.store(true, Ordering::Release);
        let view = cx.new(|cx| {
            TerminalView::attach_existing(1, None, None, session, Some((1, link.clone())), cx)
        });
        let settled = |cx: &mut gpui::TestAppContext| {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                cx.run_until_parked();
                let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
                if shown != HostLinkState::Attaching || Instant::now() >= deadline {
                    break shown;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let refused = settled(cx);
        assert!(
            matches!(refused, HostLinkState::Unavailable(_)),
            "{refused:?}"
        );
        view.read_with(cx, |view, _| {
            let (_, action, _) = view.host_link_notice().unwrap();
            assert_eq!(action, Some("Retry"));
        });
        cut.store(false, Ordering::Release);
        view.update(cx, |view, cx| view.resume_hosted_session(cx));
        assert_eq!(settled(cx), HostLinkState::Attached);
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        link.close();
        server.stop();
    }

    const RELAY_ADDRESS: &str = "PANEFLOW_TEST_RELAY_ADDRESS";
    const RELAY_ENDPOINT: &str = "PANEFLOW_TEST_RELAY_ENDPOINT";

    #[test]
    #[ignore = "helper process that carries one connection as an SSH login does"]
    fn relay_program() {
        use std::io::{Read as _, Write as _};
        use std::time::{Duration, Instant};

        let Ok(address) = std::env::var(RELAY_ADDRESS) else {
            return;
        };
        let wait = Duration::from_secs(60);
        let endpoint = std::path::PathBuf::from(std::env::var_os(RELAY_ENDPOINT).unwrap());
        let mut from_client = std::net::TcpStream::connect(address).unwrap();
        let mut to_client = from_client.try_clone().unwrap();
        let (mut recv, mut send) = paneflow_wire::Duplex::connect(&endpoint, wait)
            .unwrap()
            .split();
        std::thread::spawn(move || {
            let mut bytes = vec![0; 65536];
            while let Ok(count) = from_client.read(&mut bytes) {
                if count == 0 || send.send_all(&bytes[..count], wait).is_err() {
                    break;
                }
            }
            send.peer().break_off();
        });
        let mut bytes = vec![0; 65536];
        loop {
            match recv.recv(&mut bytes, Instant::now() + wait) {
                Ok(0) => return,
                Ok(count) => {
                    if to_client.write_all(&bytes[..count]).is_err() {
                        return;
                    }
                }
                Err(error) if paneflow_wire::transport::is_timeout(&error) => {}
                Err(_) => return,
            }
        }
    }

    struct Relayed {
        stream: paneflow_wire::transport::TcpLink,
        relay: Mutex<std::process::Child>,
    }

    impl paneflow_wire::transport::RemoteStream for Relayed {
        fn recv(&self, buffer: &mut [u8], timeout: std::time::Duration) -> std::io::Result<usize> {
            self.stream.recv(buffer, timeout)
        }

        fn send_all(&self, payload: &[u8], timeout: std::time::Duration) -> std::io::Result<()> {
            self.stream.send_all(payload, timeout)
        }

        fn break_off(&self) {
            self.stream.break_off();
        }
    }

    impl Drop for Relayed {
        fn drop(&mut self) {
            let mut relay = self.relay.lock().unwrap();
            let _ = relay.kill();
            let _ = relay.wait();
        }
    }

    fn relayed_link(
        server: &std::path::Path,
        cut: Arc<std::sync::atomic::AtomicBool>,
    ) -> paneflow_wire::link::Link {
        let server = server.to_path_buf();
        let endpoint = paneflow_wire::Endpoint::remote("lab", move |_| {
            if cut.load(std::sync::atomic::Ordering::Acquire) {
                return Err(std::io::Error::other("the way to the server is cut"));
            }
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let relay = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "terminal::view::host_attach::tests::relay_program",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                ])
                .env(RELAY_ADDRESS, listener.local_addr()?.to_string())
                .env(RELAY_ENDPOINT, &server)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            let (stream, _) = listener.accept()?;
            Ok(Relayed {
                stream: paneflow_wire::transport::TcpLink::new(stream)?,
                relay: Mutex::new(relay),
            })
        })
        .unwrap();
        paneflow_wire::link::Link::open(
            endpoint,
            paneflow_wire::link::LinkHello::new(
                "app",
                host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            ),
            |_, _| {},
        )
        .unwrap()
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Arrival {
        KnownWindow,
        NewWindow,
        OneProcessPerConnection,
    }

    fn attach_beside_a_slow_pane(
        arrival: Arrival,
        cx: &mut gpui::TestAppContext,
    ) -> ([HostLinkState; 2], [HostLinkState; 2]) {
        use std::time::{Duration, Instant};

        crate::app::layout_pins::assert_isolated_home();
        cx.executor().allow_parking();
        let patience = Duration::from_secs(60);
        let home = paneflow_home::paneflow_home().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = serde_json::from_value(
            serde_json::json!({"default_shell": shell, "shell_integration": false}),
        )
        .unwrap();
        cx.update(|cx| crate::config_snapshot::publish(&config, cx));
        let server = crate::test_server::TestServer::start(&home);
        let launch = |env| paneflow_host::CreateSession {
            shell: Some(shell.into()),
            cwd: Some(home.display().to_string()),
            env,
            ..Default::default()
        };
        if arrival == Arrival::KnownWindow {
            host_link::connect(&server.endpoint).expect("the window reaches its server");
        }
        let remote = (arrival == Arrival::OneProcessPerConnection)
            .then(|| relayed_link(&server.endpoint, Arc::default()));
        let live = || {
            let created = server.host().create(launch(Default::default())).unwrap();
            created.manifest.session
        };
        let restored = live();
        let another = remote.is_some().then(live);
        let gate = home.join("slow-pane");
        let slow = launch(
            [
                (
                    "PANEFLOW_TEST_CHILD_START_GATE".to_string(),
                    gate.display().to_string(),
                ),
                (
                    "PANEFLOW_TEST_CHILD_START_UNDATED".to_string(),
                    "1".to_string(),
                ),
            ]
            .into(),
        );
        let shown = std::thread::scope(|scope| {
            let starting = scope.spawn(|| server.host().create(slow));
            let deadline = Instant::now() + patience;
            while !gate.exists() {
                assert!(Instant::now() < deadline, "the slow pane never started");
                std::thread::sleep(Duration::from_millis(10));
            }
            let views = match (&remote, another) {
                (Some(link), Some(another)) => {
                    [(1, restored), (2, another)].map(|(id, session)| {
                        let reached = Some((id, link.clone()));
                        cx.new(|cx| {
                            TerminalView::attach_existing(1, None, None, session, reached, cx)
                        })
                    })
                }
                _ => [
                    cx.new(|cx| TerminalView::attach_restored(1, None, None, restored, cx)),
                    cx.new(|cx| TerminalView::with_cwd(1, Some(home.clone()), None, cx)),
                ],
            };
            let settle = |cx: &mut gpui::TestAppContext, done: fn(&HostLinkState) -> bool| {
                let deadline = Instant::now() + patience;
                loop {
                    cx.run_until_parked();
                    let shown = views
                        .each_ref()
                        .map(|view| view.read_with(cx, |view, _| view.terminal.host_link.clone()));
                    if shown.iter().all(done) || Instant::now() >= deadline {
                        break shown;
                    }
                    let step = Duration::from_millis(20);
                    std::thread::sleep(step);
                    cx.executor().advance_clock(step);
                }
            };
            let while_starting = settle(cx, |link| *link != HostLinkState::Attaching);
            let still_starting = gate.exists();
            std::fs::remove_file(&gate).unwrap();
            let started = starting.join().unwrap();
            assert!(
                matches!(
                    started,
                    Ok(_) | Err(paneflow_host::HostError::LaunchPending(_))
                ),
                "{:?}",
                started.err()
            );
            assert!(still_starting, "the slow pane outlasts both answers");
            let once_started = settle(cx, |link| {
                matches!(
                    link,
                    HostLinkState::Attached | HostLinkState::Unavailable(_)
                )
            });
            for view in &views {
                view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
            }
            (while_starting, once_started)
        });
        if let Some(link) = remote {
            link.close();
        }
        server.stop();
        shown
    }

    #[gpui::test]
    fn a_pane_waits_for_its_unread_saved_state_then_attaches_by_itself(
        cx: &mut gpui::TestAppContext,
    ) {
        if !crate::app::layout_pins::ran_in_its_own_home(
            a_pane_waits_for_its_unread_saved_state_then_attaches_by_itself,
        ) {
            a_restored_pane_waits_for_the_server(cx, true);
        }
    }

    #[gpui::test]
    fn a_pane_with_a_pending_restore_waits_if_its_server_stops(cx: &mut gpui::TestAppContext) {
        if !crate::app::layout_pins::ran_in_its_own_home(
            a_pane_with_a_pending_restore_waits_if_its_server_stops,
        ) {
            a_restored_pane_waits_for_the_server(cx, false);
        }
    }

    fn a_restored_pane_waits_for_the_server(cx: &mut gpui::TestAppContext, withhold_copy: bool) {
        use crate::test_server::{TestServer, Withheld, call};
        use serde_json::json;
        use std::time::{Duration, Instant};

        cx.executor().allow_parking();
        let patience = Duration::from_secs(60);
        let home = paneflow_home::paneflow_home().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({"default_shell": shell, "shell_integration": false});
        std::fs::write(home.join("paneflow.json"), config.to_string()).unwrap();
        let config = serde_json::from_value(config).unwrap();
        cx.update(|cx| crate::config_snapshot::publish(&config, cx));

        let server = TestServer::start(&home);
        let made = call(
            &server.endpoint,
            "workspace.create",
            json!({"name": "w", "cwd": home}),
            patience,
        );
        assert!(made.is_object(), "{made}");
        let shown = call(&server.endpoint, "layout.view", json!({}), patience);
        let surface = &shown["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["surface"];
        let surface_id = surface["id"].as_u64().unwrap();
        let deadline = Instant::now() + patience;
        let session = loop {
            if let Some(row) = server.host().list(None).into_iter().find(|row| row.live) {
                break row.manifest.session;
            }
            assert!(Instant::now() < deadline, "the first terminal never ran");
            std::thread::sleep(Duration::from_millis(20));
        };
        server.stop();
        let record = withhold_copy.then(|| {
            let versions = paneflow_home::surface_states_dir_in(&home)
                .join(surface_id.to_string())
                .join("session");
            let copies: Vec<_> = std::fs::read_dir(versions).unwrap().flatten().collect();
            let [copy] = copies.as_slice() else {
                panic!("a stopped server leaves one copy: {copies:?}");
            };
            let withheld = Withheld::new(copy.path().join("record.json"), &home);
            std::fs::remove_file(paneflow_host::manifest::manifest_path(&home, &session)).unwrap();
            withheld
        });

        let server = TestServer::start_after(&home, |host| {
            if !withhold_copy {
                host.expect_restore(&session).unwrap();
                assert!(host.inspect(&session).unwrap().pending_launch);
            }
        });
        if withhold_copy {
            server.restore_every_terminal();
        }
        let view = cx.new(|cx| {
            let mut view =
                TerminalView::attach_restored(1, Some(home.clone()), None, session.clone(), cx);
            view.launch.surface_id = surface_id;
            view.recover_when_restored();
            view
        });
        let settle = |done: fn(&HostLinkState) -> bool| {
            let deadline = Instant::now() + patience;
            loop {
                cx.run_until_parked();
                let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
                if done(&shown) || Instant::now() >= deadline {
                    let notice = view.read_with(cx, |view, _| view.host_link_notice());
                    let id = view.read_with(cx, |view, _| view.terminal.session_id.clone());
                    break (shown, notice, id);
                }
                let step = Duration::from_millis(20);
                std::thread::sleep(step);
                cx.executor().advance_clock(step);
            }
        };
        let (link, notice, waiting_for) = settle(|link| *link != HostLinkState::Attaching);
        assert_eq!(waiting_for, session);
        if withhold_copy {
            let (message, action, _) = notice.expect("the pane says why it waits");
            assert!(message.contains("cannot be read yet"), "{message}");
            assert!(message.contains("record.json"), "{message}");
            assert!(action.is_none());
            assert!(server.host().list(None).is_empty(), "nothing new started");
        } else {
            assert_eq!(link, HostLinkState::Reconnecting);
            assert!(!server.host().inspect(&session).unwrap().live);
        }

        let endpoint = server.endpoint.clone();
        server.stop();
        const NO_SERVER: &str = "The terminal server is stopped. Waiting for it to start.";
        let (shown, notice, waiting_for) = settle(|link| match link {
            HostLinkState::WaitingForTheSavedState(message) => message == NO_SERVER,
            HostLinkState::Attached | HostLinkState::Ended(_) | HostLinkState::Unavailable(_) => {
                true
            }
            _ => false,
        });
        assert_eq!(
            shown,
            HostLinkState::WaitingForTheSavedState(NO_SERVER.into())
        );
        assert_eq!(notice, Some((NO_SERVER.into(), None, None)));
        assert_eq!(waiting_for, session);
        assert!(host_link::connect(&endpoint).is_err());

        if let Some(record) = record {
            record.give_back();
        }
        let server = TestServer::start(&home);
        server.restore_every_terminal();
        let (link, _, attached_to) = settle(|link| {
            matches!(
                link,
                HostLinkState::Attached | HostLinkState::Ended(_) | HostLinkState::Unavailable(_)
            )
        });
        assert_eq!((link, attached_to), (HostLinkState::Attached, session));
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        server.stop();
    }

    #[gpui::test]
    fn a_pane_cut_at_any_step_of_its_attach_waits_then_attaches_by_itself(
        cx: &mut gpui::TestAppContext,
    ) {
        if !crate::app::layout_pins::ran_in_its_own_home(
            a_pane_cut_at_any_step_of_its_attach_waits_then_attaches_by_itself,
        ) {
            a_pane_waits_out_a_cut_at_each_step(false, cx);
        }
    }

    #[gpui::test]
    fn a_remote_pane_cut_at_any_step_of_its_attach_waits_then_attaches_by_itself(
        cx: &mut gpui::TestAppContext,
    ) {
        if !crate::app::layout_pins::ran_in_its_own_home(
            a_remote_pane_cut_at_any_step_of_its_attach_waits_then_attaches_by_itself,
        ) {
            a_pane_waits_out_a_cut_at_each_step(true, cx);
        }
    }

    fn a_pane_waits_out_a_cut_at_each_step(remote: bool, cx: &mut gpui::TestAppContext) {
        use crate::test_server::{AnswerCuts, TestServer, call, frame_content};
        use serde_json::json;
        use std::time::{Duration, Instant};

        fn names(sent: &[u8], method: &str) -> bool {
            String::from_utf8_lossy(&frame_content(sent).1).contains(&format!("\"{method}\""))
        }

        cx.executor().allow_parking();
        let patience = Duration::from_secs(60);
        let home = paneflow_home::paneflow_home().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({"default_shell": shell, "shell_integration": false});
        std::fs::write(home.join("paneflow.json"), config.to_string()).unwrap();
        let config = serde_json::from_value(config).unwrap();
        cx.update(|cx| crate::config_snapshot::publish(&config, cx));
        let server = TestServer::start(&home);
        let made = call(
            &server.endpoint,
            "workspace.create",
            json!({"name": "w", "cwd": home}),
            patience,
        );
        assert!(made.is_object(), "{made}");
        let deadline = Instant::now() + patience;
        let session = loop {
            if let Some(row) = server.host().list(None).into_iter().find(|row| row.live) {
                break row.manifest.session;
            }
            assert!(Instant::now() < deadline, "the first terminal never ran");
            std::thread::sleep(Duration::from_millis(20));
        };
        let settle = |view: &gpui::Entity<TerminalView>,
                      cx: &mut gpui::TestAppContext,
                      done: fn(&HostLinkState) -> bool| {
            let deadline = Instant::now() + patience;
            loop {
                cx.run_until_parked();
                let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
                if done(&shown) || Instant::now() >= deadline {
                    break shown;
                }
                let step = Duration::from_millis(20);
                std::thread::sleep(step);
                cx.executor().advance_clock(step);
            }
        };
        let through = |cuts: &Arc<AnswerCuts>| {
            let endpoint = cuts.endpoint(&server.endpoint);
            if !remote {
                crate::control_link::forget(&server.endpoint);
                return crate::control_link::adopt_for_test(&server.endpoint, endpoint);
            }
            let hello = paneflow_wire::link::LinkHello::new("app", host_link::CLIENT_NAME, "1");
            let link = paneflow_wire::link::Link::open(endpoint, hello, |_, _| {}).unwrap();
            link.call("workspace.attach_all", json!({}), patience)
                .unwrap();
            link
        };
        let shown_over = |link: &paneflow_wire::link::Link, cx: &mut gpui::TestAppContext| {
            let reached = remote.then(|| (1, link.clone()));
            cx.new(|cx| match reached {
                Some(_) => {
                    TerminalView::attach_existing(1, None, None, session.clone(), reached, cx)
                }
                None => TerminalView::attach_restored(1, None, None, session.clone(), cx),
            })
        };

        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Pane {
            Running,
            New,
            Restarted,
            Ended,
        }
        type Step = (&'static str, Pane, fn(&[u8]) -> bool, &'static [usize]);
        let steps: [Step; 9] = [
            (
                "greet",
                Pane::Running,
                |sent| names(sent, "host.hello"),
                &[0],
            ),
            (
                "inspect",
                Pane::Running,
                |sent| names(sent, "session.inspect"),
                &[0],
            ),
            (
                "ticket",
                Pane::Running,
                |sent| names(sent, "data.connect"),
                &[0],
            ),
            (
                "take",
                Pane::Running,
                |sent| names(sent, "workspace.attach"),
                &[0],
            ),
            (
                "follow",
                Pane::Running,
                |sent| sent.starts_with(b"GET /api/data "),
                &[0, 60],
            ),
            (
                "saved state",
                Pane::Running,
                |sent| sent.starts_with(b"GET /api/data "),
                &[200, 240, 280, 400],
            ),
            (
                "launch",
                Pane::New,
                |sent| names(sent, "session.create"),
                &[0],
            ),
            (
                "last lines",
                Pane::Ended,
                |sent| names(sent, "session.text"),
                &[0],
            ),
            (
                "restart",
                Pane::Restarted,
                |sent| names(sent, "session.restart"),
                &[0],
            ),
        ];
        let mut wrong = Vec::new();
        for (step, pane, asks, bytes_let_through) in steps {
            if remote && matches!(pane, Pane::New | Pane::Restarted) {
                continue;
            }
            if pane == Pane::Ended {
                server.host().stop(&session, None).unwrap();
            }
            let cuts = AnswerCuts::to_what(asks);
            let link = through(&cuts);
            let programs = || {
                let known = server.host().list(None);
                let generation = server.host().inspect(&session).unwrap().manifest.generation;
                (known.len(), generation.get())
            };
            let (sessions, generation) = programs();
            let once = match pane {
                Pane::New => (sessions + 1, generation),
                Pane::Restarted => (sessions, generation + 1),
                Pane::Running | Pane::Ended => (sessions, generation),
            };
            cuts.plan(bytes_let_through);
            cuts.refuse_past_the_plan(true);
            let view = match pane {
                Pane::New => cx.new(|cx| TerminalView::with_cwd(1, Some(home.clone()), None, cx)),
                Pane::Running | Pane::Ended | Pane::Restarted => shown_over(&link, cx),
            };
            if pane == Pane::Restarted {
                view.update(cx, |view, _| view.outside_the_layout = true);
                let ended = settle(&view, cx, |link| matches!(link, HostLinkState::Ended(_)));
                assert!(
                    matches!(ended, HostLinkState::Ended(_)),
                    "{step}: {ended:?}"
                );
                view.update(cx, |view, cx| {
                    let generation = server.host().inspect(&session).unwrap().manifest.generation;
                    let intent = SessionIntent::Restart {
                        expected: Some(generation),
                    };
                    view.start_hosted_session(intent, false, cx);
                });
            }
            let cut = settle(&view, cx, |link| *link != HostLinkState::Attaching);
            let deadline = Instant::now() + patience;
            while !cuts.is_plan_done() && cut == HostLinkState::Reconnecting {
                assert!(Instant::now() < deadline, "{step}: not every cut was made");
                settle(&view, cx, |_| true);
                std::thread::sleep(Duration::from_millis(20));
                cx.executor().advance_clock(Duration::from_millis(20));
            }
            let still = settle(&view, cx, |_| true);
            let after_the_cut_request = programs();
            cuts.refuse_past_the_plan(false);
            let settled = settle(&view, cx, |link| {
                matches!(
                    link,
                    HostLinkState::Attached
                        | HostLinkState::Ended(_)
                        | HostLinkState::Unavailable(_)
                )
            });
            let settles = match &settled {
                HostLinkState::Ended(end) => {
                    pane == Pane::Ended
                        && matches!(end.kind, host_link::HostLinkEndKind::Exited { .. })
                        && !end.detail.contains("no longer available")
                }
                settled => pane != Pane::Ended && *settled == HostLinkState::Attached,
            };
            assert_eq!(after_the_cut_request, once, "{step}: the cut request ran");
            assert_eq!(programs(), once, "{step}: it ran only once");
            let waits = [&cut, &still].map(|shown| *shown == HostLinkState::Reconnecting);
            if !settles || waits != [true, true] {
                wrong.push((step, cut, still, settled));
            }
            view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
            if remote {
                link.close();
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        if remote {
            server.host().restart(&session, None).unwrap();
        }

        let cuts = AnswerCuts::to_what(|sent| names(sent, "session.inspect"));
        let link = through(&cuts);
        cuts.plan(&[0]);
        cuts.refuse_past_the_plan(true);
        let view = shown_over(&link, cx);
        let cut = settle(&view, cx, |link| *link != HostLinkState::Attaching);
        assert_eq!(cut, HostLinkState::Reconnecting);
        server.stop();
        cuts.refuse_past_the_plan(false);
        if !remote {
            settle(&view, cx, |link| *link != HostLinkState::Reconnecting);
        }
        for _ in 0..50 {
            let waiting = settle(&view, cx, |_| true);
            assert!(
                matches!(
                    waiting,
                    HostLinkState::Reconnecting | HostLinkState::WaitingForTheSavedState(_)
                ),
                "{waiting:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
            cx.executor().advance_clock(Duration::from_millis(20));
        }
        let server = TestServer::start(&home);
        server.restore_every_terminal();
        let settled = settle(&view, cx, |link| {
            matches!(
                link,
                HostLinkState::Attached | HostLinkState::Ended(_) | HostLinkState::Unavailable(_)
            )
        });
        assert_eq!(settled, HostLinkState::Attached);
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        link.close();
        server.stop();
    }

    #[gpui::test]
    fn a_pane_waiting_for_its_server_says_at_once_that_an_old_one_took_its_place(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::test_server::{OldServer, TestServer};
        use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
        use std::io;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        struct Current(paneflow_wire::Peer, Mutex<RecvHalf>, Mutex<SendHalf>);

        enum Reached {
            Current(Current),
            Old(OldServer),
        }

        impl RemoteStream for Reached {
            fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
                match self {
                    Self::Current(to) => {
                        to.1.lock().unwrap().recv(buffer, Instant::now() + timeout)
                    }
                    Self::Old(old) => old.recv(buffer, timeout),
                }
            }

            fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
                match self {
                    Self::Current(to) => to.2.lock().unwrap().send_all(payload, timeout),
                    Self::Old(old) => old.send_all(payload, timeout),
                }
            }

            fn break_off(&self) {
                if let Self::Current(to) = self {
                    to.0.break_off();
                }
            }
        }

        const CURRENT: usize = 0;
        const NONE: usize = 1;
        const OLD: usize = 2;
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        let session = paneflow_config::schema::SessionId::new();
        let running = Arc::new(AtomicUsize::new(CURRENT));
        let (dialed, path) = (Arc::clone(&running), server.endpoint.clone());
        let endpoint = paneflow_wire::Endpoint::remote("lab", move |timeout| {
            Ok(match dialed.load(Ordering::Acquire) {
                CURRENT => {
                    let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
                    let peer = duplex.peer();
                    let (reader, writer) = duplex.split();
                    Reached::Current(Current(peer, Mutex::new(reader), Mutex::new(writer)))
                }
                OLD => Reached::Old(OldServer::default()),
                _ => return Err(io::ErrorKind::ConnectionRefused.into()),
            })
        })
        .unwrap();
        let hello = paneflow_wire::link::LinkHello::new("app", host_link::CLIENT_NAME, "1");
        let link = paneflow_wire::link::Link::open(endpoint, hello, |_, _| {}).unwrap();
        running.store(NONE, Ordering::Release);
        link.drop_connection_for_test();
        let deadline = Instant::now() + Duration::from_secs(60);
        while link.is_connected() {
            assert!(Instant::now() < deadline, "the connection is never lost");
            std::thread::sleep(Duration::from_millis(5));
        }
        let view = cx.new(|cx| {
            TerminalView::attach_existing(1, None, None, session, Some((1, link.clone())), cx)
        });
        let shows = |wanted: fn(&HostLinkState) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                cx.run_until_parked();
                let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
                if wanted(&shown) {
                    break;
                }
                assert!(Instant::now() < deadline, "{shown:?}");
                std::thread::sleep(Duration::from_millis(20));
                cx.executor().advance_clock(Duration::from_millis(20));
            }
        };
        cx.run_until_parked();
        let shown = view.read_with(cx, |view, _| view.terminal.host_link.clone());
        assert_eq!(
            shown,
            HostLinkState::Attaching,
            "an attempt on a link that is down holds a thread of the background executor"
        );
        shows(|shown| *shown == HostLinkState::Reconnecting);
        running.store(OLD, Ordering::Release);
        shows(
            |shown| matches!(shown, HostLinkState::Unavailable(why) if why.contains("refused its control connection")),
        );
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        link.close();
        server.stop();
    }

    #[test]
    fn a_ghostty_start_error_reports_the_initialization_phase_and_os_error() {
        let os_error = anyhow::Error::new(std::io::Error::from_raw_os_error(5));
        let failure = classify_ghostty_start_error(GhosttyStartError::Initialization(os_error));
        assert_eq!(failure.phase, TerminalBackendFailurePhase::Initialization);
        assert_eq!(
            failure.reason_code,
            TerminalBackendFailureDiagnostics::GHOSTTY_INITIALIZATION_FAILED
        );
        assert_eq!(failure.os_error, Some(5));
    }

    #[test]
    fn backend_start_failure_reports_once_per_process() {
        let reported = std::sync::atomic::AtomicBool::new(false);
        assert!(claim_backend_failure_report(&reported));
        assert!(!claim_backend_failure_report(&reported));

        let fresh = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(backend_failure_level(&fresh), log::Level::Error);
        assert_eq!(backend_failure_level(&fresh), log::Level::Debug);
        assert_eq!(backend_failure_level(&fresh), log::Level::Debug);
    }

    #[test]
    fn only_the_restored_resolution_of_a_pane_recovers() {
        use paneflow_config::schema::SessionGeneration;
        let lost = host_link::HostLinkEnd::from_reconnection(
            paneflow_host::SessionReconnection::Lost,
            SessionGeneration::FIRST,
        );
        let missing = host_link::HostLinkEnd::missing();
        assert_eq!(
            restore_recovery(true, &lost, None),
            Some((
                SessionIntent::Restart {
                    expected: Some(SessionGeneration::FIRST)
                },
                false
            ))
        );
        assert_eq!(
            restore_recovery(true, &missing, None),
            Some((SessionIntent::Create, true))
        );
        for end in [&lost, &missing] {
            assert_eq!(
                restore_recovery(false, end, None),
                None,
                "a pane that ends after its restored resolution keeps its button"
            );
        }
    }

    #[test]
    fn retry_on_an_unavailable_pane_replays_the_intent_it_started_with() {
        use paneflow_config::schema::SessionGeneration;
        let unavailable = HostLinkState::Unavailable("refused".into());
        let restart = SessionIntent::Restart {
            expected: Some(SessionGeneration::FIRST),
        };
        for recorded in [SessionIntent::Create, SessionIntent::Reattach, restart] {
            assert_eq!(
                resume_intent(&unavailable, recorded, None),
                Some((recorded, false)),
                "the same session id is kept for {recorded:?}"
            );
        }
        assert_eq!(
            resume_intent(
                &HostLinkState::Ended(host_link::HostLinkEnd::missing()),
                SessionIntent::Reattach,
                None
            ),
            Some((SessionIntent::Create, true))
        );
        for waiting in [
            HostLinkState::Attaching,
            HostLinkState::Attached,
            HostLinkState::Reconnecting,
            HostLinkState::WaitingForAnotherPane,
        ] {
            assert_eq!(resume_intent(&waiting, SessionIntent::Create, None), None);
        }
    }

    #[gpui::test]
    fn a_program_relaunched_in_the_focused_pane_copies_at_once_when_the_policy_allows_it(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::layout_pins::{assert_isolated_home, ran_in_its_own_home};
        use paneflow_config::schema::Osc52ClipboardConfig;
        use std::time::{Duration, Instant};

        if ran_in_its_own_home(
            a_program_relaunched_in_the_focused_pane_copies_at_once_when_the_policy_allows_it,
        ) {
            return;
        }
        assert_isolated_home();
        cx.executor().allow_parking();
        let home = paneflow_home::paneflow_home().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = serde_json::from_value(
            serde_json::json!({"default_shell": shell, "shell_integration": false}),
        )
        .unwrap();
        cx.update(|cx| crate::config_snapshot::publish(&config, cx));
        std::fs::write(
            home.join("output.txt"),
            "\x1b]9;copy asked\x07\x1b]52;c;Y29waWVk\x07",
        )
        .unwrap();
        let server = crate::test_server::TestServer::start(&home);
        crate::control_link::link(&server.endpoint)
            .unwrap()
            .call(
                "workspace.attach_all",
                serde_json::json!({"event_scope": "all"}),
                Duration::from_secs(30),
            )
            .unwrap();

        for (policy, expected) in [
            (Osc52ClipboardConfig::Off, "before"),
            (Osc52ClipboardConfig::Copy, "copied"),
        ] {
            let state = TerminalState::new_display_only(24, 80);
            let (view, cx) =
                cx.add_window_view(|_, cx| TerminalView::from_state_for_test(1, state, cx));
            let heard = std::rc::Rc::new(std::cell::Cell::new(false));
            let hears = heard.clone();
            cx.update(|window, cx| {
                window.activate_window();
                window.focus(&view.read(cx).focus_handle.clone(), cx);
                cx.subscribe(&view, move |_, event: &TerminalEvent, _| {
                    if matches!(event, TerminalEvent::ProgramNotification { .. }) {
                        hears.set(true);
                    }
                })
                .detach();
            });
            cx.run_until_parked();
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
            view.update(cx, |view, cx| {
                assert!(view.was_focused);
                view.stay_outside_the_layout();
                view.terminal.osc52_policy = policy;
                view.terminal
                    .mark_host_link(HostLinkState::Ended(host_link::HostLinkEnd::missing()));
                view.relaunch_in(home.clone(), cx);
            });
            let mut asked = false;
            let deadline = Instant::now() + Duration::from_secs(30);
            while !heard.get() {
                cx.run_until_parked();
                view.update(cx, |view, _| {
                    if !asked && view.terminal.host_link == HostLinkState::Attached {
                        let print = if cfg!(windows) { "type" } else { "cat" };
                        view.write_text(&format!("{print} output.txt\r")).unwrap();
                        asked = true;
                    }
                });
                assert!(
                    Instant::now() < deadline,
                    "the relaunched program never printed: {:?}",
                    view.read_with(cx, |view, _| view.terminal.host_link.clone())
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            let copied = |cx: &mut gpui::VisualTestContext| {
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default()
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            while policy == Osc52ClipboardConfig::Copy
                && copied(cx) != expected
                && Instant::now() < deadline
            {
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(copied(cx), expected, "osc52_clipboard {policy:?}");
            view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        }
        server.stop();
    }

    #[gpui::test]
    fn pane_notices_follow_the_toast_shape_and_glass(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};

        let (view, cx) = cx.add_window_view(|_, cx| TerminalView::display_only_for_test(1, cx));
        cx.simulate_resize(size(px(600.), px(400.)));
        for (style, glass, link) in [
            (Rounded, false, HostLinkState::WaitingForAnotherPane),
            (Rounded, true, HostLinkState::Reconnecting),
            (
                Classic,
                true,
                HostLinkState::Unavailable("Server unavailable".into()),
            ),
            (
                Classic,
                false,
                HostLinkState::Ended(HostLinkEnd::exited(1, None)),
            ),
        ] {
            view.update(cx, |view, cx| {
                crate::config_snapshot::publish(
                    &paneflow_config::schema::PaneFlowConfig {
                        interface_style: Some(style),
                        glass_panes: Some(glass),
                        ..Default::default()
                    },
                    cx,
                );
                crate::ui_primitives::interface_style::set_interface_style(style, cx);
                view.terminal.host_link = link;
                cx.notify();
            });
            cx.run_until_parked();
            let frame = cx.debug_bounds("host-link-bar").expect("pane notice");
            assert!((frame.center().x - px(300.)).abs() <= px(0.5));
            let radius = match style {
                Rounded => frame.size.height / 2.,
                Classic => px(12.),
            };
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                let scale = window.scale_factor();
                let bounds = frame.scale(scale);
                let quads = window.painted_quads();
                let mut layers = quads.iter().filter(|q| {
                    q.bounds == bounds && q.corner_radii.top_left.0 == radius.as_f32() * scale
                });
                assert!(
                    layers.clone().any(|q| q.background.as_solid().is_some()),
                    "{style:?} fill"
                );
                assert_eq!(
                    layers.any(|q| q.background.as_solid().is_none()),
                    glass,
                    "{style:?} glass"
                );
            });
        }
    }

    #[gpui::test]
    fn in_a_narrow_pane_the_removed_access_notice_stays_inside_the_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};

        let (view, cx) = cx.add_window_view(|_, cx| TerminalView::display_only_for_test(1, cx));
        view.update(cx, |view, cx| {
            view.terminal.remote = true;
            view.terminal.host_link = HostLinkState::Ended(HostLinkEnd::access_removed());
            cx.notify();
        });
        for width in [px(crate::layout::MIN_PANE_SIZE), px(240.), px(600.)] {
            cx.simulate_resize(size(width, px(400.)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let text = cx
                .debug_bounds(HOST_LINK_TEXT)
                .expect("the notice is painted");
            assert!(
                text.left() >= px(0.) && text.right() <= width,
                "the notice spans {:?}..{:?}, outside the {width:?} pane",
                text.left(),
                text.right()
            );
        }
    }

    #[gpui::test]
    fn a_pane_says_its_access_was_removed_and_stops_dialing_but_waits_out_a_network_cut(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::test_server::{Network, TestServer, call, pair_through, pairing_address};
        use serde_json::json;
        use std::time::{Duration, Instant};

        cx.executor().allow_parking();
        let patience = Duration::from_secs(30);
        let (home, laptop) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let address = pairing_address();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({
            "default_shell": shell,
            "shell_integration": false,
            "server": {"pairing": {"listen": [address.to_string()]}},
        });
        std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
        let server = TestServer::start(home.path());
        let network = Network::to(address);
        let (entry, device) = pair_through(&network, &server, laptop.path());
        let created = server
            .host()
            .create(paneflow_host::CreateSession {
                shell: Some(shell.into()),
                cwd: Some(home.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        let link = paneflow_wire::link::Link::open(
            entry.endpoint().unwrap(),
            paneflow_wire::link::LinkHello::new(
                "app",
                host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            ),
            |_, _| {},
        )
        .unwrap();
        let view = cx.new(|cx| {
            TerminalView::attach_existing(
                1,
                None,
                None,
                created.manifest.session.clone(),
                Some((1, link.clone())),
                cx,
            )
        });
        let shows = |cx: &mut gpui::TestAppContext, wanted: Option<&str>| {
            let deadline = Instant::now() + patience;
            loop {
                cx.run_until_parked();
                let (attaching, notice) = view.read_with(cx, |view, _| {
                    (
                        view.terminal.host_link == HostLinkState::Attaching,
                        view.host_link_notice(),
                    )
                });
                if !attaching && notice.as_ref().map(|(text, ..)| text.as_str()) == wanted {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "the pane shows {notice:?} instead of {wanted:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        shows(cx, None);

        network.cut();
        shows(cx, Some("Reconnecting"));
        let before = network.dials();
        let deadline = Instant::now() + patience;
        while network.dials() < before + 3 {
            assert!(Instant::now() < deadline, "a cut pane keeps dialing");
            std::thread::sleep(Duration::from_millis(20));
        }
        shows(cx, Some("Reconnecting"));
        network.restore();
        shows(cx, None);

        call(&server.endpoint, "server.pairing.remove", device, patience);
        shows(
            cx,
            Some(
                "This server removed your access. Pair with it again in Settings > Devices, then select Retry in the sidebar.",
            ),
        );
        std::thread::sleep(Duration::from_secs(2));
        let dialed = network.dials();
        std::thread::sleep(Duration::from_secs(6));
        assert_eq!(network.dials(), dialed, "a removed device stops dialing");
        view.update(cx, |view, _| view.terminal.ghostty_session().shutdown());
        link.close();
        server.stop();
    }
}
