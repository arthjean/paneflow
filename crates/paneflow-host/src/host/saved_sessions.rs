use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionGeneration, SessionId};
use serde::{Deserialize, Serialize};

use super::{
    CellSize, CreateSession, DEFAULT_COLS, DEFAULT_ROWS, Durability, HostError,
    MAX_PENDING_LAUNCHES, OperationId, ResumeRequest, SessionAppearance, SessionHost,
    SessionRecord, default_shell, launch_of, pending_launches, resolve_cwd,
};
use crate::manifest::{
    ManifestError, SessionLifecycle, SessionManifest, manifest_path, now_ms, read_manifest,
};
use crate::persistence::WriteClass;
use crate::process::{ProcessIdentity, ProcessVerdict};

pub(super) const MAX_LATE_RESTORES: usize = 2 * MAX_PENDING_LAUNCHES;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<SessionAppearance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<CellSize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreTicket {
    session: SessionId,
    operation: OperationId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreEnd {
    Started,
    Withdrawn,
}

impl SessionRecord {
    fn waits_for(&self, ticket: &RestoreTicket) -> bool {
        self.awaits_restore == Some(ticket.operation)
    }
}

pub(super) fn refuse_withdrawn(
    record: &SessionRecord,
    restore: Option<&RestoreTicket>,
) -> Result<(), HostError> {
    match restore.filter(|ticket| !record.waits_for(ticket)) {
        Some(withdrawn) => Err(HostError::SessionNotLive(withdrawn.session.clone())),
        None => Ok(()),
    }
}

fn without_the_last_run(manifest: SessionManifest) -> SessionManifest {
    SessionManifest {
        title: None,
        last_hook: None,
        hook_revision: 0,
        generation_started_at_ms: None,
        declared_status: None,
        program_status_capable: false,
        program_status_reported: false,
        facts: Default::default(),
        runtime: None,
        final_output: None,
        updated_at_ms: 0,
        ..manifest
    }
}

impl SessionHost {
    pub fn record_to_save(&self, session: &SessionId) -> Option<(SessionManifest, SessionLook)> {
        let sessions = self.lock_sessions();
        let record = sessions.get(session)?;
        if record.launch.is_some() || record.awaits_restore.is_some() {
            return None;
        }
        let manifest = record
            .manifest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let look = SessionLook {
            appearance: record.appearance.clone(),
            cell: record.cell,
        };
        Some((without_the_last_run(manifest), look))
    }

    pub fn take_back(&self, saved: SessionManifest) -> Result<(), ManifestError> {
        let session = saved.session.clone();
        let durability = Durability::default();
        let untaken = loop {
            if self.lock_sessions().contains_key(&session) {
                return Ok(());
            }
            let removals_before_the_read = self.persistence.removals_done();
            self.persistence
                .wait_for_the_previous_holder(&session, self.opens_by)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            let mut manifest = match read_manifest(&manifest_path(&self.home, &session)) {
                Ok(unread_before) => unread_before,
                Err(ManifestError::UnsupportedSchema { .. }) => return Ok(()),
                Err(ManifestError::Io(error)) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                Err(error) => {
                    log::warn!(
                        "paneflow-host: session {session} comes back from the copy saved with its pane: {error}"
                    );
                    SessionManifest {
                        updated_at_ms: now_ms(),
                        ..saved.clone()
                    }
                }
            };
            let (_, untaken) = self.take_over_record(&mut manifest);
            #[cfg(test)]
            self.barrier(super::Barrier::TakenBackRead);
            let mut sessions = self.lock_sessions();
            let Entry::Vacant(free) = sessions.entry(session.clone()) else {
                return Ok(());
            };
            let Some(was_dropped) = self.persistence.claim_what_was_read(
                &session,
                &durability,
                removals_before_the_read,
            ) else {
                continue;
            };
            if was_dropped {
                manifest.updated_at_ms = now_ms();
            }
            free.insert(SessionRecord {
                durability,
                ..SessionRecord::fresh(Arc::new(Mutex::new(manifest)))
            });
            break untaken;
        };
        let written =
            self.queue_record(&session, WriteClass::Critical)
                .and_then(|write| match write {
                    Some(write) if !untaken.is_empty() => {
                        write.wait(self.opens_by.saturating_duration_since(Instant::now()))
                    }
                    _ => Ok(()),
                });
        self.announce_session_change(&session);
        match written {
            Ok(()) => untaken
                .iter()
                .for_each(|closed| self.withdraw_untaken_handoff(closed)),
            Err(error) => {
                log::warn!("paneflow-host: session {session} is not saved yet: {error}");
            }
        }
        Ok(())
    }

    pub fn take_back_described(&self, request: &CreateSession) -> Result<(), ManifestError> {
        let session = request.session.clone().unwrap_or_default();
        let shell = request.shell.clone().unwrap_or_else(|| default_shell().0);
        let size = (
            request
                .cols
                .filter(|cols| *cols > 0)
                .unwrap_or(DEFAULT_COLS),
            request
                .rows
                .filter(|rows| *rows > 0)
                .unwrap_or(DEFAULT_ROWS),
        );
        let cwd = resolve_cwd(request.cwd.as_deref());
        let launch = launch_of(request, shell, size);
        self.take_back(SessionManifest {
            host_instance: crate::HostInstanceToken::new(),
            lifecycle: SessionLifecycle::Lost,
            ..self.first_manifest(&session, request, &cwd, launch)
        })?;
        self.give_look(
            &session,
            SessionLook {
                appearance: request.appearance.clone(),
                cell: request.cell,
            },
        );
        Ok(())
    }

    pub fn give_look(&self, session: &SessionId, look: SessionLook) {
        let appearance = look
            .appearance
            .filter(|appearance| appearance.validate().is_ok());
        let for_the_running_one = {
            let mut sessions = self.lock_sessions();
            let Some(record) = sessions.get_mut(session) else {
                return;
            };
            record.cell = record
                .cell
                .or(look.cell.filter(|cell| cell.validate().is_ok()));
            if record.appearance.is_some() {
                return;
            }
            if record.runtime.is_none() {
                record.appearance = appearance;
                return;
            }
            appearance
        };
        if let Some(appearance) = for_the_running_one
            && let Err(error) = self.set_appearance(session, None, appearance)
        {
            log::warn!("paneflow-host: session {session} keeps the default colors: {error}");
        }
    }

    pub fn restart_in(&self, session: &SessionId, folder: &std::path::Path) {
        if let Some(record) = self.lock_sessions().get(session)
            && record.runtime.is_none()
        {
            let mut manifest = record
                .manifest
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            manifest.current_cwd = Some(folder.display().to_string());
        }
    }

    pub fn expect_restore(&self, session: &SessionId) -> Option<RestoreTicket> {
        let mut sessions = self.lock_sessions();
        let record = sessions
            .get_mut(session)
            .filter(|record| !record.is_live() && !record.is_starting() && !record.stays_stopped)?;
        let operation = self.next_operation();
        record.awaits_restore = Some(operation);
        Some(RestoreTicket {
            session: session.clone(),
            operation,
        })
    }

    pub fn awaits_restore_on(&self, server: &str, session: &SessionId) -> bool {
        self.lock_sessions().get(session).is_some_and(|record| {
            let is_there =
                |manifest: &SessionManifest| manifest.launch.host.as_deref() == Some(server);
            record.awaits_restore.is_some()
                && record
                    .manifest
                    .lock()
                    .is_ok_and(|manifest| is_there(&manifest))
        })
    }

    pub fn end_restore(&self, ticket: &RestoreTicket) {
        if let Some(record) = self
            .lock_sessions()
            .get_mut(&ticket.session)
            .filter(|record| record.waits_for(ticket))
        {
            record.awaits_restore = None;
        }
        self.launch_slots.notify_all();
    }

    pub fn withdraw_restores(&self) {
        for record in self.lock_sessions().values_mut() {
            record.awaits_restore = None;
        }
        self.launch_slots.notify_all();
    }

    pub fn still_awaited_after(&self, ticket: &RestoreTicket, pause: Duration) -> bool {
        let (_sessions, waited) = self
            .launch_slots
            .wait_timeout_while(self.lock_sessions(), pause, |sessions| {
                sessions
                    .get(&ticket.session)
                    .is_some_and(|record| record.waits_for(ticket))
            })
            .unwrap_or_else(PoisonError::into_inner);
        waited.timed_out()
    }

    pub(super) fn admit_late_restore(&self, session: &SessionId, generation: SessionGeneration) {
        let mut sessions = self.lock_sessions();
        if pending_launches(&sessions)
            .filter(|launch| launch.late_restore)
            .count()
            >= MAX_LATE_RESTORES
        {
            return;
        }
        if let Some(launch) = sessions
            .get_mut(session)
            .and_then(|record| record.launch.as_mut())
            .filter(|launch| launch.generation == generation && !launch.late_restore)
        {
            launch.late_restore = true;
            self.launch_slots.notify_all();
        }
    }

    fn restart_when_a_slot_is_free(
        &self,
        ticket: &RestoreTicket,
        generation: SessionGeneration,
        resume: Option<&ResumeRequest>,
        far: Option<Arc<crate::far::Far>>,
    ) -> Result<super::SessionSummary, HostError> {
        loop {
            let restarted = self.restart_session(
                &ticket.session,
                Some(generation),
                resume,
                far.clone(),
                Some(ticket),
            );
            match restarted {
                Err(HostError::Busy(_)) => {}
                outcome => return outcome,
            }
        }
    }

    pub fn restore_session(
        &self,
        ticket: &RestoreTicket,
        wait: Duration,
    ) -> Result<RestoreEnd, HostError> {
        while self.awaited_by_a_serving_host(ticket) {
            let restored = self.start_restored(ticket, wait);
            if !self.still_awaited_after(ticket, Duration::ZERO) {
                break;
            }
            match restored {
                Ok(generation) if !self.has_run(&ticket.session, generation) => {}
                Err(HostError::ShuttingDown) => {}
                restored => return restored.map(|_| RestoreEnd::Started),
            }
        }
        Ok(RestoreEnd::Withdrawn)
    }

    fn awaited_by_a_serving_host(&self, ticket: &RestoreTicket) -> bool {
        let is_awaited = |sessions: &BTreeMap<SessionId, SessionRecord>| {
            sessions
                .get(&ticket.session)
                .is_some_and(|record| record.waits_for(ticket))
        };
        let sessions = self
            .launch_slots
            .wait_while(self.lock_sessions(), |sessions| {
                self.is_shutting_down() && is_awaited(sessions)
            })
            .unwrap_or_else(PoisonError::into_inner);
        is_awaited(&sessions)
    }

    fn has_run(&self, session: &SessionId, generation: SessionGeneration) -> bool {
        self.lock_sessions().get(session).is_some_and(|record| {
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            record.is_live()
                || (record.launch.is_none()
                    && manifest.generation >= generation
                    && !matches!(manifest.lifecycle, SessionLifecycle::Failed { .. }))
        })
    }

    fn start_restored(
        &self,
        ticket: &RestoreTicket,
        wait: Duration,
    ) -> Result<SessionGeneration, HostError> {
        let session = &ticket.session;
        let (manifest, runs) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            (manifest, record.is_live() || record.launch.is_some())
        };
        let expected = if runs {
            manifest.generation
        } else {
            let far = manifest
                .launch
                .host
                .as_deref()
                .map(|host| self.restore_remote_terminal(host, session))
                .transpose()?;
            let resume = far
                .is_none()
                .then(|| {
                    self.resume_candidate(&manifest)
                        .filter(|candidate| {
                            candidate.settled && !self.stops_its_restoration(&manifest, candidate)
                        })
                        .filter(|candidate| {
                            manifest
                                .program_resume
                                .get(candidate.record)
                                .is_some_and(|record| {
                                    ProcessIdentity {
                                        pid: record.owner.pid,
                                        started_at: Some(record.owner.started_at),
                                    }
                                    .verify()
                                        == ProcessVerdict::Gone
                                })
                        })
                        .map(|candidate| ResumeRequest {
                            record: Some(candidate.record),
                        })
                })
                .flatten();
            let starting = self.restart_when_a_slot_is_free(
                ticket,
                manifest.generation,
                resume.as_ref(),
                far.clone(),
            );
            if !matches!(&starting, Ok(_) | Err(HostError::LaunchPending(_)))
                && let Some(far) = far
            {
                far.leave();
            }
            match starting {
                Ok(started) if !started.pending_launch => manifest.generation.next(),
                Ok(_) | Err(HostError::LaunchPending(_)) => {
                    let generation = manifest.generation.next();
                    self.admit_late_restore(session, generation);
                    generation
                }
                Err(HostError::SessionLive(_) | HostError::GenerationMismatch { .. }) => {
                    return Ok(manifest.generation.next());
                }
                Err(error) => return Err(error),
            }
        };
        match self.wait_for_restored_session(session, expected, Instant::now() + wait) {
            Ok(()) | Err(HostError::GenerationMismatch { .. }) => Ok(expected),
            Err(HostError::SessionNotLive(_)) if self.shows_the_end_of_a_far(session) => {
                Ok(expected)
            }
            Err(error) => Err(error),
        }
    }

    fn shows_the_end_of_a_far(&self, session: &SessionId) -> bool {
        self.far_terminal(session)
            .is_some_and(|far| far.has_ended_there())
    }

    pub fn saved_remote_needs_answer(&self, session: &SessionId) -> bool {
        self.saved_remote_host(session)
            .is_some_and(|host| self.machines.saved_remote_needs_answer(&host))
    }

    pub fn authorize_saved_reconnect(
        &self,
        session: &SessionId,
        asker: impl crate::ssh::Asker + 'static,
    ) -> bool {
        self.saved_remote_host(session)
            .is_some_and(|host| self.machines.authorize_saved_reconnect(&host, asker))
    }

    fn restore_remote_terminal(
        &self,
        host: &str,
        session: &SessionId,
    ) -> Result<Arc<crate::far::Far>, HostError> {
        let failed = |error: crate::far::FarError| {
            let (session, reason) = (session.clone(), error.message.clone());
            if error.says_it_is_gone() {
                HostError::RemoteLost { session, reason }
            } else if error.code == crate::protocol::ERR_INVALID_PARAMS {
                HostError::SpawnFailed { session, reason }
            } else {
                HostError::RemoteUnreachable { session, reason }
            }
        };
        let record = self.listed_server(host).map_err(failed)?;
        let far = crate::far::Far::restore(&self.machines, &record, self.home(), session)
            .map_err(failed)?;
        far.terminal.shown_by(self.weak_self(), session.clone());
        Ok(far.terminal)
    }

    pub fn resumes_a_program(&self, session: &SessionId) -> bool {
        self.lock_sessions().get(session).is_some_and(|record| {
            record.resume_attempt.as_ref().is_some_and(|attempt| {
                !matches!(
                    attempt.outcome,
                    super::AttemptOutcome::Refused | super::AttemptOutcome::Failed
                )
            })
        })
    }

    pub fn running_session(&self, session: &SessionId) -> Option<super::CreatedSession> {
        let sessions = self.lock_sessions();
        let record = sessions
            .get(session)
            .filter(|record| record.is_live() || record.launch.is_some())?;
        Some(super::CreatedSession {
            session: session.clone(),
            record: Arc::downgrade(&record.manifest),
        })
    }
}
