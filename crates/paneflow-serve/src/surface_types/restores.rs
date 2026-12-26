use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use paneflow_api::methods::availability::{
    Availability, REMOTE_CONNECTION_NEEDS_ANSWER, RESTORE_FAILED,
};
use paneflow_config::schema::SessionId;
use paneflow_host::{HostError, far::FarVariant};

use super::availability::{Outage, TRIES, next_try};
use super::{RemoteBlock, Surfaces, Worker};

pub(super) struct FailedRestore {
    session: SessionId,
    availability: Availability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    Everything,
    DrawnByTheServer,
    Nothing,
}

struct WhenOver<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for WhenOver<F> {
    fn drop(&mut self) {
        if let Some(over) = self.0.take() {
            over();
        }
    }
}

pub(super) fn unread(error: &str) -> Availability {
    Availability::unavailable(
        RESTORE_FAILED,
        format!(
            "The saved state of this terminal cannot be read yet: {error}. The server tries again by itself."
        ),
    )
}

struct Waiting {
    surface: u64,
    session: SessionId,
    failures: u32,
}

impl Surfaces {
    fn failed_restores(&self) -> MutexGuard<'_, HashMap<u64, FailedRestore>> {
        self.failed_restores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn failed_restore(&self, surface: u64) -> Option<Availability> {
        self.failed_restores()
            .get(&surface)
            .map(|failed| failed.availability.clone())
    }

    pub(super) fn show_unread(&self, surface: u64, session: SessionId, error: &str) {
        let availability = unread(error);
        self.failed_restores().insert(
            surface,
            FailedRestore {
                session,
                availability,
            },
        );
    }

    pub(crate) fn started_again(&self, surface: u64) -> bool {
        self.failed_restores().remove(&surface).is_some()
    }
}

impl Worker {
    pub fn restore_sessions(
        self: &Arc<Self>,
        restored: Restored,
        over: impl FnOnce() + Send + Sync + 'static,
    ) {
        let over = Arc::new(WhenOver(Some(over)));
        if self.surfaces.restored.set(restored).is_ok() {
            self.restore_remote_surfaces(restored);
            self.core.host().resume_remote_closures();
        }
        for (surface, session) in self.layout.terminals() {
            self.start_restoring(restored, surface, session, &over);
        }
        if restored != Restored::Nothing {
            self.start_the_drawings_without_a_record(&over);
        }
    }

    fn start_the_drawings_without_a_record<T: Send + Sync + 'static>(
        self: &Arc<Self>,
        over: &Arc<T>,
    ) {
        for surface in self.layout.drawings_without_a_record() {
            let (worker, over) = (Arc::clone(self), Arc::clone(over));
            let spawned = std::thread::Builder::new()
                .name("paneflow-restore".into())
                .spawn(move || {
                    let started = worker
                        .layout
                        .start_drawing(surface, &|events| worker.log_layout_events(events));
                    if let Err(error) = started {
                        log::warn!(
                            "paneflow-serve: surface {} is not drawn: {}",
                            surface.get(),
                            error.message
                        );
                    }
                    drop(over);
                });
            if let Err(error) = spawned {
                log::warn!(
                    "paneflow-serve: surface {} is not drawn: {error}",
                    surface.get()
                );
            }
        }
    }

    pub(super) fn retire_remote_surface(&self, surface: u64, host: &str) {
        if let Err(error) = self.core.host().queue_saved_block_close(surface, host) {
            log::warn!("paneflow-serve: cannot record remote surface {surface} closing: {error}");
        }
    }

    fn restore_remote_surfaces(self: &Arc<Self>, restored: Restored) {
        let mut wanted: HashMap<_, _> = self
            .layout
            .surfaces_without_a_process()
            .into_iter()
            .filter(|wanted| {
                wanted.definition.host.is_some() && wanted.definition.session.is_none()
            })
            .map(|wanted| (wanted.surface, wanted.definition))
            .collect();
        for (surface, host, variant) in self.core.host().saved_remote_surfaces() {
            let Some(definition) = wanted.get(&surface) else {
                self.retire_remote_surface(surface, &host);
                continue;
            };
            if definition.host.as_deref() != Some(&host)
                || !variant.split_once('.').is_some_and(|(kind, name)| {
                    kind == definition.type_name() && Some(name) == definition.variant.as_deref()
                })
            {
                self.retire_remote_surface(surface, &host);
                continue;
            }
            wanted.remove(&surface);
            self.start_remote_surface(surface, host, variant, restored != Restored::Nothing);
        }
        for surface in wanted.into_keys() {
            self.surfaces.set_remote_outage(
                surface,
                Some(Availability::unavailable(
                    RESTORE_FAILED,
                    "The saved connection for this remote surface is missing.",
                )),
            );
        }
    }

    fn start_remote_surface(
        self: &Arc<Self>,
        surface: u64,
        host: String,
        variant: String,
        restore: bool,
    ) {
        self.surfaces.remote_blocks().insert(
            surface,
            RemoteBlock {
                block: None,
                variant: FarVariant {
                    variant: variant.clone(),
                    ui: Vec::new(),
                    drag: Vec::new(),
                    drop: Vec::new(),
                    api: Default::default(),
                },
                host: host.clone(),
                session: None,
                placed: true,
            },
        );
        if !restore {
            return;
        }
        self.surfaces
            .set_remote_outage(surface, Some(Availability::starting()));
        let owner = Arc::downgrade(self);
        let started = std::thread::Builder::new()
            .name("paneflow-remote-surface-restore".into())
            .spawn(move || {
                let mut delay = Duration::from_secs(1);
                while let Some(worker) = owner.upgrade() {
                    if worker.core.host().is_shutting_down()
                        || !worker.surfaces.remote_blocks().contains_key(&surface)
                    {
                        return;
                    }
                    match worker
                        .core
                        .host()
                        .restore_remote_surface(surface, &host, &variant)
                    {
                        Ok((block, variant)) => {
                            {
                                let mut blocks = worker.surfaces.remote_blocks();
                                let Some(held) = blocks.get_mut(&surface) else {
                                    return;
                                };
                                held.block = Some(Arc::new(block));
                                held.variant = variant;
                            }
                            worker.surfaces.set_remote_outage(surface, None);
                            worker.show_availability();
                            return;
                        }
                        Err(error) => {
                            if !worker.surfaces.remote_blocks().contains_key(&surface) {
                                return;
                            }
                            let outage = Availability::unavailable(RESTORE_FAILED, error.message);
                            if worker.surfaces.set_remote_outage(surface, Some(outage)) {
                                worker.show_availability();
                            }
                        }
                    }
                    drop(worker);
                    std::thread::park_timeout(delay);
                    delay = (delay * 2).min(Duration::from_secs(30));
                }
            });
        if let Err(error) = started {
            self.surfaces.set_remote_outage(
                surface,
                Some(Availability::unavailable(
                    RESTORE_FAILED,
                    format!("The remote surface could not be restored: {error}"),
                )),
            );
        }
    }

    pub(super) fn came_back(self: &Arc<Self>, surface: u64, session: SessionId) {
        if self.surfaces.started_again(surface) {
            self.show_availability();
        }
        let is_shown = self
            .layout
            .terminals()
            .contains(&(surface, session.clone()));
        if let Some(restored) = self.surfaces.restored.get()
            && is_shown
        {
            self.start_restoring(*restored, surface, session, &Arc::new(()));
        }
    }

    pub(crate) fn retry_saved_remote_with(
        self: &Arc<Self>,
        session: &SessionId,
        asker: impl paneflow_host::ssh::Asker + 'static,
    ) -> bool {
        let Some((_, surface)) = self.layout.terminal_address(session.as_str()) else {
            return false;
        };
        let needs_answer = self
            .surfaces
            .failed_restore(surface)
            .is_some_and(|availability| availability.reason == REMOTE_CONNECTION_NEEDS_ANSWER);
        if !needs_answer || !self.core.host().authorize_saved_reconnect(session, asker) {
            return false;
        }
        self.came_back(surface, session.clone());
        true
    }

    fn start_restoring<T: Send + Sync + 'static>(
        self: &Arc<Self>,
        restored: Restored,
        surface: u64,
        session: SessionId,
        over: &Arc<T>,
    ) {
        let host = self.core.host();
        let Ok(known) = host.inspect(&session) else {
            return;
        };
        let wanted = match restored {
            Restored::Everything => true,
            Restored::DrawnByTheServer => known.manifest.launch.drawn,
            Restored::Nothing => false,
        };
        if known.owned || known.live || !wanted {
            return;
        }
        if let Some(folder) = self.layout.folder_of_its_conversation(surface) {
            host.restart_in(&session, &folder);
        }
        host.expect_restore(&session, true);
        let mut waiting = Waiting {
            surface,
            session: session.clone(),
            failures: 0,
        };
        let (worker, over) = (Arc::clone(self), Arc::clone(over));
        let spawned = std::thread::Builder::new()
            .name("paneflow-restore".into())
            .spawn(move || {
                worker.restore(&mut waiting);
                drop(over);
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: session {session} waits for its window: {error}");
            host.expect_restore(&session, false);
        }
    }

    fn restore(self: &Arc<Self>, waiting: &mut Waiting) {
        while let Some(at) = self.restore_one(waiting) {
            let pause = at.duration_since(SystemTime::now()).unwrap_or_default();
            if self.stops_within(pause) {
                return;
            }
        }
    }

    fn stops_within(&self, pause: Duration) -> bool {
        let gate = self
            .shutdown_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _gate = self
            .shutdown_requested
            .wait_timeout_while(gate, pause, |()| !self.shutdown.load(Ordering::Acquire))
            .unwrap_or_else(PoisonError::into_inner);
        self.shutdown.load(Ordering::Acquire)
    }

    fn restore_one(self: &Arc<Self>, waiting: &mut Waiting) -> Option<SystemTime> {
        let (surface, host) = (waiting.surface, self.core.host());
        let session = &waiting.session;
        let error = match host.restore_session(session, paneflow_host::bootstrap::restore_wait()) {
            Ok(()) => {
                host.expect_restore(session, false);
                self.layout.continue_conversation(surface, session);
                if self.surfaces.started_again(surface) {
                    self.show_availability();
                }
                return None;
            }
            Err(HostError::ShuttingDown | HostError::SessionNotFound(_)) => {
                host.expect_restore(session, false);
                return None;
            }
            Err(error) => error,
        };
        if host.saved_remote_needs_answer(session) {
            self.surfaces.failed_restores().insert(
                surface,
                FailedRestore {
                    session: session.clone(),
                    availability: Availability::unavailable(
                        REMOTE_CONNECTION_NEEDS_ANSWER,
                        "Reconnect to answer the SSH question for this terminal.",
                    ),
                },
            );
            host.expect_restore(session, false);
            self.show_availability();
            return None;
        }
        waiting.failures += 1;
        log::warn!(
            "paneflow-serve: session {session} did not start again (try {} of {TRIES}): {error}",
            waiting.failures
        );
        let at = (waiting.failures < TRIES).then(next_try);
        let message = match at {
            Some(_) => format!("The terminal could not start again: {error}."),
            None => {
                format!("The terminal could not start again: {error}. Restart it to try once more.")
            }
        };
        self.surfaces.failed_restores().insert(
            surface,
            FailedRestore {
                session: session.clone(),
                availability: Outage {
                    reason: RESTORE_FAILED.into(),
                    message,
                    retry_at: at,
                }
                .into(),
            },
        );
        if at.is_none() {
            host.expect_restore(session, false);
        }
        self.show_availability();
        at
    }

    pub(crate) fn forget_restores_that_started(&self) {
        let failed: Vec<(u64, SessionId)> = self
            .surfaces
            .failed_restores()
            .iter()
            .map(|(surface, failed)| (*surface, failed.session.clone()))
            .collect();
        if failed.is_empty() {
            return;
        }
        let host = self.core.host();
        let shown: HashMap<u64, SessionId> = self.layout.terminals().into_iter().collect();
        let mut changed = false;
        for (surface, session) in failed {
            let is_shown = shown.get(&surface) == Some(&session);
            let runs = host.inspect(&session).is_ok_and(|known| known.live);
            if is_shown && runs {
                self.layout.continue_conversation(surface, &session);
            }
            if runs || !is_shown {
                changed |= self.surfaces.started_again(surface);
            }
        }
        if changed {
            self.show_availability();
        }
    }
}
