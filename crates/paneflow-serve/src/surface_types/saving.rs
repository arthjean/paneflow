use std::ffi::OsStr;
use std::io::{Read as _, Write as _};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use paneflow_config::schema::SessionId;
use paneflow_config::session_file::{SessionIoRetry, retry_session_io};
use paneflow_home::held::Folder;
use paneflow_host::host::SessionLook;
use paneflow_host::{HostError, SessionManifest};

use super::live::{Running, Stage};
use super::restores::unread;
use super::{LeftOut, Surfaces};
use crate::layout_authority::LayoutAuthority;
use crate::server::Worker;
use crate::surface_states::{NotSaved, StatePart};

const RECORD: &str = "record.json";
const LOOK: &str = "look.json";
const RETRY_AFTER: Duration = Duration::from_secs(30);
const LAST_SAVE: Duration = Duration::from_secs(5);
const TRY_AGAIN_AFTER: Duration = Duration::from_millis(100);

fn save_until(
    deadline: Instant,
    save: impl Fn() -> Result<bool, NotSaved>,
) -> Result<bool, NotSaved> {
    loop {
        match save() {
            Err(NotSaved::ForNow(_)) if Instant::now() + TRY_AGAIN_AFTER < deadline => {
                std::thread::sleep(TRY_AGAIN_AFTER);
            }
            saved => return saved,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Contents {
    Saved,
    SavedInPart,
    NotSaved,
}

struct ContentSaves {
    saved: Receiver<()>,
    waiting: usize,
    deadline: Instant,
}

impl ContentSaves {
    fn wait(self) {
        for left in (1..=self.waiting).rev() {
            let patience = self.deadline.saturating_duration_since(Instant::now());
            if self.saved.recv_timeout(patience).is_err() {
                log::warn!(
                    "paneflow-serve: {left} surfaces were not saved within {LAST_SAVE:?}; they keep the state they saved before"
                );
                return;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SavedSession {
    record: SessionManifest,
    look: SessionLook,
}

#[derive(Debug, Clone)]
pub(super) struct UnreadSession {
    session: SessionId,
    error: String,
    unknown_to_the_host: bool,
}

impl UnreadSession {
    fn refusal(&self, surface: u64) -> HostError {
        HostError::SurfaceUnavailable {
            surface,
            availability: Box::new(unread(&self.error)),
        }
    }
}

enum Unread {
    ForNow(String),
    Forever(String),
}

impl SavedSession {
    fn starts_like(&self, saved: &Self) -> bool {
        self.look == saved.look && self.record.launch == saved.record.launch
    }

    fn read(folder: &Folder) -> Result<Self, Unread> {
        fn part<T: serde::de::DeserializeOwned>(folder: &Folder, name: &str) -> Result<T, Unread> {
            let path = folder.path().join(name);
            let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
            let bytes = retry_session_io(SessionIoRetry::default(), || {
                let mut bytes = Vec::new();
                folder.file(OsStr::new(name))?.read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => Unread::Forever(failed(&error)),
                _ => Unread::ForNow(failed(&error)),
            })?;
            serde_json::from_slice(&bytes).map_err(|error| Unread::Forever(failed(&error)))
        }
        Ok(Self {
            record: part(folder, RECORD)?,
            look: part(folder, LOOK)?,
        })
    }

    fn write(&self, folder: &Folder) -> Result<bool, NotSaved> {
        for (name, bytes) in [
            (RECORD, serde_json::to_vec(&self.record)),
            (LOOK, serde_json::to_vec(&self.look)),
        ] {
            let bytes = bytes.map_err(|error| NotSaved::Refused(error.to_string()))?;
            folder
                .new_private_file(OsStr::new(name))
                .and_then(|created| created.file().write_all(&bytes))?;
        }
        Ok(true)
    }
}

impl Surfaces {
    fn sessions_saved(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<u64, SavedSession>> {
        self.saved_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn give_the_saved_sessions_back(
        &self,
        layout: &LayoutAuthority,
        host: &paneflow_host::SessionHost,
    ) {
        for (surface, session) in layout.terminals() {
            let Err(error) = self.give_back(layout, host, surface, &session) else {
                continue;
            };
            log::warn!(
                "paneflow-serve: the saved state of surface {surface} is kept until it is read: {error}"
            );
            let unknown_to_the_host = host.inspect(&session).is_err();
            if unknown_to_the_host {
                self.show_unread(surface, session.clone(), &error);
            }
            self.sessions_unread().insert(
                surface,
                UnreadSession {
                    session,
                    error,
                    unknown_to_the_host,
                },
            );
        }
        if !self.sessions_unread().is_empty() {
            layout.refresh_views(&|_| {});
        }
    }

    fn sessions_unread(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<u64, UnreadSession>> {
        self.unread_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn give_back(
        &self,
        layout: &LayoutAuthority,
        host: &paneflow_host::SessionHost,
        surface: u64,
        session: &SessionId,
    ) -> Result<(), String> {
        let Some(folder) = layout
            .saved_state(surface, StatePart::Session)
            .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        let saved = match SavedSession::read(&folder) {
            Ok(saved) if saved.record.session == *session => saved,
            Ok(_) => return Ok(()),
            Err(Unread::ForNow(error)) => return Err(error),
            Err(Unread::Forever(error)) => {
                log::warn!("paneflow-serve: the saved state of surface {surface} is lost: {error}");
                return Ok(());
            }
        };
        host.take_back(saved.record.clone())
            .map_err(|error| error.to_string())?;
        host.give_look(session, saved.look.clone());
        self.sessions_saved().insert(surface, saved);
        Ok(())
    }

    pub(crate) fn may_start_in(
        &self,
        layout: &LayoutAuthority,
        host: &paneflow_host::SessionHost,
        surface: u64,
    ) -> Result<(), HostError> {
        let left = self.sessions_unread().get(&surface).cloned();
        let Some(unread) = left.filter(|unread| unread.unknown_to_the_host) else {
            return Ok(());
        };
        self.read_a_copy_left_unread(layout, host, surface)
            .map_err(|error| {
                UnreadSession {
                    error,
                    ..unread.clone()
                }
                .refusal(surface)
            })?;
        match host.inspect(&unread.session) {
            Ok(_) => Err(HostError::LaunchPending(unread.session)),
            Err(_) => Ok(()),
        }
    }

    pub(crate) fn why_not_known_yet(&self, session: &SessionId) -> Option<HostError> {
        self.sessions_unread()
            .iter()
            .find(|(_, unread)| unread.unknown_to_the_host && unread.session == *session)
            .map(|(surface, unread)| unread.refusal(*surface))
    }

    fn read_a_copy_left_unread(
        &self,
        layout: &LayoutAuthority,
        host: &paneflow_host::SessionHost,
        surface: u64,
    ) -> Result<(), String> {
        let Some(unread) = self.sessions_unread().get(&surface).cloned() else {
            return Ok(());
        };
        let replaced = || {
            !layout
                .terminals()
                .contains(&(surface, unread.session.clone()))
        };
        if !unread.unknown_to_the_host && replaced() {
            self.sessions_unread().remove(&surface);
            return Ok(());
        }
        self.give_back(layout, host, surface, &unread.session)?;
        let is_first = self.sessions_unread().remove(&surface).is_some();
        if is_first
            && unread.unknown_to_the_host
            && let Some(worker) = self.worker.get().and_then(std::sync::Weak::upgrade)
        {
            worker.came_back(surface, unread.session);
        }
        Ok(())
    }

    fn to_save_now(&self) -> Vec<(Running, bool)> {
        let now = Instant::now();
        let is_due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        self.live()
            .values_mut()
            .filter(|instance| {
                instance.placed && (is_due(instance.save_at) || is_due(instance.look_again_at))
            })
            .filter_map(|instance| match &instance.stage {
                Stage::Running(running) => {
                    let running = running.clone();
                    let changed = is_due(instance.save_at);
                    if changed {
                        instance.save_at = None;
                    }
                    instance.look_again_at = None;
                    Some((running, changed))
                }
                Stage::Starting | Stage::Unavailable(_) | Stage::Ended => None,
            })
            .collect()
    }

    fn look_again_later(&self, surface: u64) {
        if let Some(instance) = self.live().get_mut(&surface) {
            instance.look_again_at = Some(Instant::now() + RETRY_AFTER);
        }
    }

    fn background_saves(&self) -> std::sync::MutexGuard<'_, Vec<std::thread::JoinHandle<()>>> {
        self.background_saves
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn has_background_saves(&self) -> bool {
        !self.background_saves().is_empty()
    }

    fn save_later(&self, surface: u64) {
        if let Some(instance) = self.live().get_mut(&surface) {
            instance.save_at = Some(Instant::now() + RETRY_AFTER);
        }
    }
}

impl Worker {
    pub(crate) fn save_what_changed(self: &Arc<Self>) {
        crate::threads::reap(&mut self.surfaces.background_saves());
        for (running, changed) in self.surfaces.to_save_now() {
            let worker = Arc::clone(self);
            let surface = running.surface();
            let spawned = std::thread::Builder::new()
                .name("paneflow-serve-surface-save".into())
                .spawn(move || {
                    if worker.is_stopping() {
                        return;
                    }
                    let left_out = if changed {
                        LeftOut::ReadableAgain
                    } else {
                        running.left_out()
                    };
                    let contents = match left_out {
                        LeftOut::Nothing => Contents::Saved,
                        LeftOut::ReadableAgain => worker.save_contents_of(&running, Instant::now()),
                        LeftOut::UnreadableForNow | LeftOut::UnreadableForLong => {
                            Contents::SavedInPart
                        }
                    };
                    match contents {
                        Contents::Saved => {}
                        Contents::SavedInPart => {
                            worker.surfaces.look_again_later(running.surface());
                        }
                        Contents::NotSaved => worker.surfaces.save_later(running.surface()),
                    }
                });
            match spawned {
                Ok(save) => self.surfaces.background_saves().push(save),
                Err(error) => {
                    log::warn!("paneflow-serve: surface {surface} is saved later: {error}");
                    self.surfaces.save_later(surface);
                }
            }
        }
        if self.surfaces.saving_sessions.swap(true, Ordering::AcqRel) {
            return;
        }
        let worker = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-session-save".into())
            .spawn(move || {
                let turn = worker.take_the_turn_to_save_sessions();
                if !worker.is_stopping() {
                    worker.read_the_copies_left_unread();
                    let unsaved = worker.save_the_sessions(SavedSession::eq, || {
                        worker.is_stopping() || worker.core.host().is_shutting_down()
                    });
                    for (surface, error) in unsaved {
                        log::debug!(
                            "paneflow-serve: the terminal of surface {surface} is saved later: {error}"
                        );
                    }
                    worker.layout.forget_the_states_of_closed_surfaces();
                    if worker.layout.knows_every_surface() {
                        worker
                            .surfaces
                            .keep_only(&|| worker.layout.held_surfaces());
                    }
                }
                drop(turn);
                worker
                    .surfaces
                    .saving_sessions
                    .store(false, Ordering::Release);
            });
        match spawned {
            Ok(save) => self.surfaces.background_saves().push(save),
            Err(error) => {
                self.surfaces
                    .saving_sessions
                    .store(false, Ordering::Release);
                log::warn!("paneflow-serve: the terminals are saved later: {error}");
            }
        }
    }

    pub(crate) fn end_background_saves(&self) {
        let saves = std::mem::take(&mut *self.surfaces.background_saves());
        crate::threads::join_until(saves, Instant::now() + LAST_SAVE);
    }

    fn save_contents_of(&self, running: &Running, deadline: Instant) -> Contents {
        let surface = running.surface();
        let mut contents = Contents::NotSaved;
        loop {
            let saved = save_until(deadline, || {
                self.layout.save_state(
                    (surface, StatePart::Contents),
                    |folder| running.save(folder),
                    || running.surface.committed(),
                )
            });
            if let Err(error) = saved {
                log::warn!(
                    "paneflow-serve: surface {surface} keeps the state it saved before: {error}"
                );
                return contents;
            }
            contents = Contents::SavedInPart;
            loop {
                let left_out = running.left_out();
                if left_out == LeftOut::Nothing {
                    return Contents::Saved;
                }
                if left_out == LeftOut::UnreadableForLong
                    || Instant::now() + TRY_AGAIN_AFTER >= deadline
                {
                    log::warn!(
                        "paneflow-serve: surface {surface} is saved without what cannot be read"
                    );
                    return contents;
                }
                std::thread::sleep(TRY_AGAIN_AFTER);
                if left_out == LeftOut::ReadableAgain {
                    break;
                }
            }
        }
    }

    pub(super) fn save_contents(self: &Arc<Self>, surfaces: &[Running]) {
        self.start_saving_contents(surfaces, Instant::now() + LAST_SAVE)
            .wait();
    }

    fn start_saving_contents(
        self: &Arc<Self>,
        surfaces: &[Running],
        deadline: Instant,
    ) -> ContentSaves {
        let (done, saved) = channel();
        let mut waiting = 0;
        for running in surfaces {
            let (worker, running, done) = (Arc::clone(self), running.clone(), done.clone());
            let spawned = std::thread::Builder::new()
                .name("paneflow-serve-surface-save".into())
                .spawn(move || {
                    worker.save_contents_of(&running, deadline);
                    let _ = done.send(());
                });
            match spawned {
                Ok(_) => waiting += 1,
                Err(error) => log::warn!("paneflow-serve: a surface is not saved: {error}"),
            }
        }
        ContentSaves {
            saved,
            waiting,
            deadline,
        }
    }

    pub(crate) fn save_everything(self: &Arc<Self>) {
        let running: Vec<Running> = self
            .surfaces
            .live()
            .values()
            .filter(|instance| instance.placed)
            .filter_map(|instance| match &instance.stage {
                Stage::Running(running) => Some(running.clone()),
                Stage::Starting | Stage::Unavailable(_) | Stage::Ended => None,
            })
            .collect();
        let deadline = Instant::now() + LAST_SAVE;
        let contents = self.start_saving_contents(&running, deadline);
        let turn = self.take_the_turn_to_save_sessions();
        let unsaved = loop {
            let unsaved = self.save_the_sessions(SavedSession::starts_like, || false);
            if !unsaved
                .iter()
                .any(|(_, error)| matches!(error, NotSaved::ForNow(_)))
                || Instant::now() + TRY_AGAIN_AFTER >= deadline
            {
                break unsaved;
            }
            std::thread::sleep(TRY_AGAIN_AFTER);
        };
        drop(turn);
        for (surface, error) in unsaved {
            log::warn!(
                "paneflow-serve: the terminal of surface {surface} keeps the state it saved before: {error}"
            );
        }
        contents.wait();
    }

    pub(crate) fn take_the_turn_to_save_sessions(&self) -> std::sync::MutexGuard<'_, ()> {
        self.surfaces
            .session_saves
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn is_stopping(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn read_the_copies_left_unread(&self) {
        let unread: Vec<u64> = self.surfaces.sessions_unread().keys().copied().collect();
        if unread.is_empty() {
            return;
        }
        let held = self.layout.held_surfaces();
        for surface in unread {
            if !held.contains(&surface) {
                self.surfaces.sessions_unread().remove(&surface);
            } else if let Err(error) =
                self.surfaces
                    .read_a_copy_left_unread(&self.layout, self.core.host(), surface)
            {
                log::debug!(
                    "paneflow-serve: the saved state of surface {surface} is still not read: {error}"
                );
            }
        }
    }

    fn save_the_sessions(
        &self,
        is_saved: impl Fn(&SavedSession, &SavedSession) -> bool,
        ends_with_the_server: impl Fn() -> bool,
    ) -> Vec<(u64, NotSaved)> {
        let mut unsaved = Vec::new();
        let shown: Vec<(u64, SessionId)> = self.layout.terminals();
        self.surfaces
            .sessions_saved()
            .retain(|surface, _| shown.iter().any(|(known, _)| known == surface));
        for (surface, session) in shown {
            if self.surfaces.sessions_unread().contains_key(&surface) {
                continue;
            }
            let Some((record, look)) = self.core.host().record_to_save(&session) else {
                continue;
            };
            if ends_with_the_server() {
                return unsaved;
            }
            let now = SavedSession { record, look };
            let kept = self
                .surfaces
                .sessions_saved()
                .get(&surface)
                .is_some_and(|saved| is_saved(&now, saved));
            if kept {
                continue;
            }
            let saved = self.layout.save_state(
                (surface, StatePart::Session),
                |folder| now.write(&folder),
                || (),
            );
            match saved {
                Ok(_) => {
                    self.surfaces.sessions_saved().insert(surface, now);
                }
                Err(error) => unsaved.push((surface, error)),
            }
        }
        unsaved
    }
}
