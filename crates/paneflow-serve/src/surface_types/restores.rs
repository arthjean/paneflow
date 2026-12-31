use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use paneflow_api::methods::availability::{
    Availability, REMOTE_CONNECTION_NEEDS_ANSWER, RESTORE_FAILED,
};
use paneflow_config::schema::SessionId;
use paneflow_host::far::FarVariant;
use paneflow_host::host::{HostError, RestoreEnd, RestoreTicket};
use paneflow_host::protocol::ERR_SURFACE_GONE;
use paneflow_host::worker_lane::{ERR_NOT_FOUND, LostRemote};

use super::availability::{Outage, TRIES, next_try, next_try_after};
use super::{RemoteBlock, Surfaces, Worker};
use crate::launcher::LaunchError;

const REMOTE_RETRY_FIRST: Duration = Duration::from_secs(1);
const REMOTE_RETRY_CEILING: Duration = Duration::from_secs(30);

fn next_remote_try(delay: &mut Duration) -> SystemTime {
    let at = next_try_after(*delay);
    *delay = (*delay * 2).min(REMOTE_RETRY_CEILING);
    at
}

pub(super) struct UnfinishedRestore {
    session: SessionId,
    availability: Availability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    Everything,
    DrawnByTheServer,
    Nothing,
    LostThere,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreOptions {
    Defaults,
    Described,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellTry {
    First,
    Second,
    AsNew,
}

struct Waiting {
    surface: u64,
    session: SessionId,
    ticket: RestoreTicket,
    failures: u32,
    shell_try: ShellTry,
    remote_delay: Duration,
    over: Option<Arc<dyn Any + Send + Sync>>,
}

impl Surfaces {
    fn unfinished_restores(&self) -> MutexGuard<'_, HashMap<u64, UnfinishedRestore>> {
        self.unfinished_restores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn unfinished_restore(&self, surface: u64) -> Option<Availability> {
        self.unfinished_restores()
            .get(&surface)
            .map(|unfinished| unfinished.availability.clone())
    }

    pub(super) fn show_unread(&self, surface: u64, session: SessionId, error: &str) {
        let availability = unread(error);
        self.unfinished_restores().insert(
            surface,
            UnfinishedRestore {
                session,
                availability,
            },
        );
    }

    fn all_restore_options(&self) -> MutexGuard<'_, HashMap<SessionId, RestoreOptions>> {
        self.restore_options
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn restore_options(&self, session: &SessionId) -> Option<RestoreOptions> {
        self.all_restore_options().get(session).copied()
    }

    pub(crate) fn started_again(&self, surface: u64) -> bool {
        self.unfinished_restores().remove(&surface).is_some()
    }
}

impl Worker {
    pub(super) fn panes_wait_for(&self, server: &str) -> bool {
        let waiting: HashSet<u64> = self
            .surfaces
            .unfinished_restores()
            .iter()
            .filter(|(_, unfinished)| unfinished.availability.comes_back())
            .map(|(surface, _)| *surface)
            .collect();
        self.surfaces.waits_for_blocks_of(server)
            || self.layout.terminals().iter().any(|(surface, session)| {
                waiting.contains(surface) && self.core.host().awaits_restore_on(server, session)
            })
    }

    pub fn restore_sessions(
        self: &Arc<Self>,
        restored: Restored,
        over: impl FnOnce() + Send + Sync + 'static,
    ) {
        let over = Arc::new(WhenOver(Some(over)));
        if self.surfaces.restored.set(restored).is_ok() {
            self.restore_remote_surfaces(restored);
            self.close_what_was_asked_before();
        }
        for (surface, session) in self.layout.terminals() {
            self.start_restoring(restored, surface, session, &over);
        }
        if restored != Restored::Nothing {
            self.start_the_drawings_without_a_record(&over);
        }
    }

    fn close_what_was_asked_before(self: &Arc<Self>) {
        let worker = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-remote-close-first".into())
            .spawn(move || {
                worker.config.wait_for_the_first_load();
                worker.core.host().resume_remote_closures();
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: saved remote closings wait for the next one: {error}");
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
                if let Some(worker) = owner.upgrade() {
                    worker.config.wait_for_the_first_load();
                }
                let mut delay = REMOTE_RETRY_FIRST;
                while let Some(worker) = owner.upgrade() {
                    if worker.core.host().is_shutting_down()
                        || !worker.surfaces.remote_blocks().contains_key(&surface)
                    {
                        return;
                    }
                    let next_try = match worker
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
                                held.block = Some(block);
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
                            if matches!(error.code, ERR_NOT_FOUND | ERR_SURFACE_GONE) {
                                log::warn!(
                                    "paneflow-serve: remote surface {surface} is closed: {}",
                                    error.message
                                );
                                if worker.close_lost_surface(surface) {
                                    return;
                                }
                                worker.surfaces.set_remote_outage(
                                    surface,
                                    Some(Availability::unavailable(
                                        RESTORE_FAILED,
                                        format!(
                                            "The surface cannot start again: {}. Close it here too.",
                                            error.message
                                        ),
                                    )),
                                );
                                worker.show_availability();
                                return;
                            }
                            let next_try = next_remote_try(&mut delay);
                            let outage = Outage {
                                reason: RESTORE_FAILED.into(),
                                message: format!(
                                    "The surface could not start again: {}.",
                                    error.message.trim_end_matches('.')
                                ),
                                retry_at: Some(next_try),
                            };
                            if worker
                                .surfaces
                                .set_remote_outage(surface, Some(outage.into()))
                            {
                                worker.show_availability();
                            }
                            next_try
                        }
                    };
                    drop(worker);
                    std::thread::park_timeout(
                        next_try
                            .duration_since(SystemTime::now())
                            .unwrap_or_default(),
                    );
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
        let is_shown = self
            .layout
            .terminals()
            .contains(&(surface, session.clone()));
        let is_remote = self.is_a_remote_terminal(&session);
        if !is_remote {
            self.no_longer_waits(surface);
        }
        let starts = is_shown
            && self.surfaces.restored.get().is_some_and(|restored| {
                self.start_restoring(*restored, surface, session, &Arc::new(()))
            });
        if is_remote && !starts {
            self.no_longer_waits(surface);
        }
    }

    pub(crate) fn close_lost_remote(self: &Arc<Self>, shown: LostRemote<'_>) {
        let surface = match shown {
            LostRemote::Session(session) => self
                .layout
                .terminal_address(session.as_str())
                .map(|(_, surface)| surface),
            LostRemote::Surface(surface) => Some(surface),
        };
        if let Some(surface) = surface {
            self.close_lost_surface(surface);
        }
    }

    pub(crate) fn start_remote_again(self: &Arc<Self>, session: &SessionId) {
        if let Some((_, surface)) = self.layout.terminal_address(session.as_str()) {
            self.start_restoring(Restored::LostThere, surface, session.clone(), &Arc::new(()));
        }
    }

    fn is_a_remote_terminal(&self, session: &SessionId) -> bool {
        self.core
            .host()
            .inspect(session)
            .is_ok_and(|known| known.manifest.launch.host.is_some())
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
            .unfinished_restore(surface)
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
    ) -> bool {
        let host = self.core.host();
        if restored == Restored::Everything && host.inspect(&session).is_err() {
            self.take_a_lost_terminal_back(surface, &session);
        }
        let Ok(known) = host.inspect(&session) else {
            return false;
        };
        let wanted = match restored {
            Restored::Everything | Restored::LostThere => true,
            Restored::DrawnByTheServer => known.manifest.launch.drawn,
            Restored::Nothing => false,
        };
        let runs_here = known.owned && restored != Restored::LostThere;
        if runs_here || known.live || !wanted {
            return false;
        }
        if let Some(folder) = self.layout.folder_of_its_conversation(surface) {
            host.restart_in(&session, &folder);
        }
        let Some(ticket) = host.expect_restore(&session) else {
            return false;
        };
        if known.manifest.launch.host.is_some() {
            self.surfaces.unfinished_restores().insert(
                surface,
                UnfinishedRestore {
                    session: session.clone(),
                    availability: Availability::starting(),
                },
            );
            self.show_availability();
        }
        let mut waiting = Waiting {
            surface,
            session: session.clone(),
            ticket: ticket.clone(),
            failures: 0,
            shell_try: ShellTry::First,
            remote_delay: REMOTE_RETRY_FIRST,
            over: Some(Arc::clone(over) as _),
        };
        let worker = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-restore".into())
            .spawn(move || worker.restore(&mut waiting));
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: session {session} waits for its window: {error}");
            host.end_restore(&ticket);
            if known.manifest.launch.host.is_some() {
                self.no_longer_waits(surface);
            }
            return false;
        }
        true
    }

    fn take_a_lost_terminal_back(&self, surface: u64, session: &SessionId) {
        if self.surfaces.unfinished_restore(surface).is_some() {
            return;
        }
        let taken = match self.layout.describe_lost_terminal(surface, session) {
            Ok(Some(described)) => self
                .core
                .host()
                .take_back_described(&described)
                .map_err(|error| error.to_string()),
            Ok(None) => return,
            Err(LaunchError::Unreachable(error) | LaunchError::Refused(error)) => Err(error),
        };
        match taken {
            Ok(()) => log::warn!(
                "paneflow-serve: the server has no record of session {session}, so surface {surface} starts a new terminal"
            ),
            Err(error) => {
                log::warn!("paneflow-serve: the terminal of surface {surface} is lost: {error}");
            }
        }
    }

    fn restore(self: &Arc<Self>, waiting: &mut Waiting) {
        self.restore_until_it_ends(waiting);
        self.surfaces.all_restore_options().remove(&waiting.session);
    }

    fn restore_until_it_ends(self: &Arc<Self>, waiting: &mut Waiting) {
        if self.is_a_remote_terminal(&waiting.session) {
            self.config.wait_for_the_first_load();
        }
        while let Some(at) = self.restore_one(waiting) {
            let pause = at.duration_since(SystemTime::now()).unwrap_or_default();
            if !self.core.host().still_awaited_after(&waiting.ticket, pause) {
                self.no_longer_waits(waiting.surface);
                return;
            }
        }
    }

    fn no_longer_waits(&self, surface: u64) {
        if self.surfaces.started_again(surface) {
            self.show_availability();
        }
    }

    fn runs_a_shell(&self, session: &SessionId) -> bool {
        self.core.host().inspect(session).is_ok_and(|known| {
            let launch = known.manifest.launch;
            !launch.drawn && launch.host.is_none()
        })
    }

    fn waits_for_the_disk(&self, session: &SessionId) -> bool {
        self.core
            .host()
            .inspect(session)
            .is_ok_and(|known| known.pending_launch && known.durability_error.is_some())
    }

    fn describe_as_new(&self, waiting: &mut Waiting) {
        let (surface, session) = (waiting.surface, &waiting.session);
        waiting.shell_try = ShellTry::AsNew;
        self.surfaces
            .all_restore_options()
            .insert(session.clone(), RestoreOptions::Described);
        if let Ok(Some(described)) = self.layout.describe_lost_terminal(surface, session)
            && let Some(folder) = described.cwd
        {
            self.core.host().restart_in(session, Path::new(&folder));
        }
    }

    fn try_a_shell_again(&self, waiting: &mut Waiting, ran_out_of_time: bool) -> bool {
        let session = waiting.session.clone();
        if ran_out_of_time {
            if self.waits_for_the_disk(&session) {
                return true;
            }
            waiting.shell_try = match waiting.shell_try {
                ShellTry::First => ShellTry::Second,
                ShellTry::Second => ShellTry::AsNew,
                ShellTry::AsNew => return false,
            };
            return true;
        }
        if self.surfaces.restore_options(&session) != Some(RestoreOptions::Defaults) {
            log::warn!("paneflow-serve: session {session} starts with the default options");
            self.surfaces
                .all_restore_options()
                .insert(session, RestoreOptions::Defaults);
            return true;
        }
        if waiting.shell_try == ShellTry::AsNew {
            return false;
        }
        self.describe_as_new(waiting);
        true
    }

    fn restore_one(self: &Arc<Self>, waiting: &mut Waiting) -> Option<SystemTime> {
        let host = self.core.host();
        let is_a_shell = self.runs_a_shell(&waiting.session);
        let wait = if is_a_shell {
            paneflow_host::bootstrap::restore_wait_of_a_shell()
        } else {
            paneflow_host::bootstrap::restore_wait()
        };
        let restored = host.restore_session(&waiting.ticket, wait);
        if let Err(error @ (HostError::SpawnFailed { .. } | HostError::LaunchPending(_))) =
            &restored
            && is_a_shell
        {
            let ran_out_of_time = matches!(error, HostError::LaunchPending(_));
            log::warn!(
                "paneflow-serve: session {} did not start again: {error}",
                waiting.session
            );
            if self.try_a_shell_again(waiting, ran_out_of_time) {
                return Some(SystemTime::now());
            }
            log::warn!(
                "paneflow-serve: surface {} is closed because its terminal failed to start",
                waiting.surface
            );
            host.end_restore(&waiting.ticket);
            self.no_longer_waits(waiting.surface);
            self.close_lost_surface(waiting.surface);
            return None;
        }
        let surface = waiting.surface;
        let (session, ticket) = (&waiting.session, &waiting.ticket);
        let error = match restored {
            Ok(RestoreEnd::Started) => {
                host.end_restore(ticket);
                self.layout.continue_conversation(surface, session);
                self.no_longer_waits(surface);
                return None;
            }
            Ok(RestoreEnd::Withdrawn) => {
                self.no_longer_waits(surface);
                return None;
            }
            Err(error) => error,
        };
        if host.saved_remote_needs_answer(session) {
            host.end_restore(ticket);
            self.surfaces.unfinished_restores().insert(
                surface,
                UnfinishedRestore {
                    session: session.clone(),
                    availability: Availability::unavailable(
                        REMOTE_CONNECTION_NEEDS_ANSWER,
                        "Reconnect to answer the SSH question for this terminal.",
                    ),
                },
            );
            self.show_availability();
            return None;
        }
        if matches!(error, HostError::RemoteLost { .. }) {
            log::warn!("paneflow-serve: the terminal is closed: {error}");
            host.end_restore(ticket);
            if self.close_lost_surface(surface) {
                return None;
            }
        }
        let is_lost = matches!(error, HostError::RemoteLost { .. });
        let at = if is_lost {
            None
        } else if matches!(error, HostError::RemoteUnreachable { .. }) {
            log::warn!("paneflow-serve: {error}");
            waiting.over = None;
            Some(next_remote_try(&mut waiting.remote_delay))
        } else {
            waiting.failures += 1;
            log::warn!(
                "paneflow-serve: session {session} did not start again (try {} of {TRIES}): {error}",
                waiting.failures
            );
            (waiting.failures < TRIES).then(next_try)
        };
        let message = match at {
            Some(_) => format!("The terminal could not start again: {error}."),
            None if self.is_a_remote_terminal(session) => {
                format!("The terminal could not start again: {error}.")
            }
            None => {
                format!("The terminal could not start again: {error}. Restart it to try once more.")
            }
        };
        self.surfaces.unfinished_restores().insert(
            surface,
            UnfinishedRestore {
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
            host.end_restore(ticket);
        }
        self.show_availability();
        at
    }

    pub(crate) fn forget_restores_that_started(&self) {
        let failed: Vec<(u64, SessionId)> = self
            .surfaces
            .unfinished_restores()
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
