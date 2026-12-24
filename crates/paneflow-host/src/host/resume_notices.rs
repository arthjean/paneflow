use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use paneflow_api::methods::program_records::{ResumeChangeReason, ResumeRecordRow};
use paneflow_config::schema::SessionId;
use paneflow_program_resume::{AttemptPhase, RecordStore};

use super::{SessionHost, SessionManifest};
use crate::persistence::WriteClass;

type RulesStamp = [Option<(SystemTime, u64)>; 2];

#[derive(Clone, PartialEq)]
struct StoreShape {
    records: Vec<(u64, u64, Option<AttemptPhase>)>,
    chosen: Option<u64>,
}

#[derive(Default)]
pub(super) struct ResumeNotices {
    reasons: Mutex<BTreeMap<SessionId, ResumeChangeReason>>,
    told: Mutex<Told>,
}

#[derive(Default)]
struct Told {
    rules: Option<RulesStamp>,
    sessions: BTreeMap<SessionId, ToldSession>,
}

struct ToldSession {
    shape: StoreShape,
    rows: Vec<ResumeRecordRow>,
}

struct HeldStore {
    session: SessionId,
    manifest: Arc<Mutex<SessionManifest>>,
    durability: super::Durability,
    shape: StoreShape,
    reason: Option<ResumeChangeReason>,
}

impl StoreShape {
    fn of(store: &RecordStore) -> Self {
        Self {
            records: store
                .records()
                .iter()
                .map(|record| {
                    (
                        record.id.get(),
                        record.revision,
                        record.attempt.as_ref().map(|attempt| attempt.phase),
                    )
                })
                .collect(),
            chosen: store.candidate().map(|record| record.id.get()),
        }
    }

    fn reason_since(&self, known: &Self) -> ResumeChangeReason {
        if self.records == known.records {
            ResumeChangeReason::Foreground
        } else if self.records.iter().all(|held| known.records.contains(held)) {
            ResumeChangeReason::Clear
        } else {
            ResumeChangeReason::Report
        }
    }
}

fn rules_stamp(home: &Path) -> RulesStamp {
    [
        home.join("paneflow.json"),
        paneflow_config::declared::path_in(home),
    ]
    .map(|path| {
        let metadata = std::fs::metadata(path).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    })
}

impl ResumeNotices {
    pub(super) fn because(&self, session: &SessionId, reason: ResumeChangeReason) {
        self.reasons
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.clone(), reason);
    }

    fn take_reason(&self, session: &SessionId) -> Option<ResumeChangeReason> {
        self.reasons
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session)
    }
}

impl SessionHost {
    pub(crate) fn publish_resume_changes(&self) {
        let mut told = self
            .resume_notices
            .told
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let rules = rules_stamp(&self.home);
        let rules_changed = told.rules.is_some_and(|known| known != rules);
        told.rules = Some(rules);
        let held = self.held_stores();
        told.sessions
            .retain(|session, _| held.iter().any(|store| store.session == *session));
        for store in held {
            self.publish_resume_change(&mut told, store, rules_changed);
        }
    }

    fn held_stores(&self) -> Vec<HeldStore> {
        self.lock_sessions()
            .iter()
            .map(|(session, record)| {
                let manifest = record
                    .manifest
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                HeldStore {
                    session: session.clone(),
                    shape: StoreShape::of(&manifest.program_resume),
                    reason: self.resume_notices.take_reason(session),
                    manifest: Arc::clone(&record.manifest),
                    durability: Arc::clone(&record.durability),
                }
            })
            .collect()
    }

    fn publish_resume_change(&self, told: &mut Told, store: HeldStore, rules_changed: bool) {
        let known = told.sessions.get(&store.session);
        let was_empty = known.is_none_or(|known| known.shape.records.is_empty());
        if store.shape.records.is_empty() && was_empty {
            if store.reason.is_some() {
                self.tell_resume_records(told, &store, ResumeChangeReason::Clear);
            }
            return;
        }
        let moved = known.is_none_or(|known| known.shape != store.shape);
        if !moved && !rules_changed {
            return;
        }
        if rules_changed {
            self.keep_newly_named_variables(&store.manifest, &store.durability);
        }
        let first_sight = known.is_none() && store.reason.is_none();
        if first_sight {
            if let Ok(rows) = self.resume_records(Some(&store.session)) {
                told.sessions.insert(
                    store.session,
                    ToldSession {
                        shape: store.shape,
                        rows,
                    },
                );
            }
            return;
        }
        let reason = if moved {
            store.reason.unwrap_or_else(|| {
                known.map_or(ResumeChangeReason::Report, |known| {
                    store.shape.reason_since(&known.shape)
                })
            })
        } else {
            ResumeChangeReason::RulesChanged
        };
        self.tell_resume_records(told, &store, reason);
    }

    fn tell_resume_records(&self, told: &mut Told, store: &HeldStore, reason: ResumeChangeReason) {
        let Ok(rows) = self.resume_records(Some(&store.session)) else {
            return;
        };
        let known = told.sessions.insert(
            store.session.clone(),
            ToldSession {
                shape: store.shape.clone(),
                rows: rows.clone(),
            },
        );
        let unchanged = known.is_some_and(|known| known.rows == rows);
        if unchanged && reason == ResumeChangeReason::RulesChanged {
            return;
        }
        self.publish_resume_news(
            &store.session,
            rows.into_iter().map(|row| row.summary).collect(),
            reason,
        );
    }

    fn keep_newly_named_variables(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &super::Durability,
    ) {
        let owners: Vec<_> = manifest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .program_resume
            .records()
            .iter()
            .map(|record| (record.id, record.owner, record.facts.variables.clone()))
            .collect();
        let found: Vec<_> = owners
            .into_iter()
            .map(|(id, owner, held)| {
                let mut variables = self.kept_variables_of(owner);
                variables.retain(|name, _| !held.contains_key(name));
                (id, variables)
            })
            .filter(|(_, variables)| !variables.is_empty())
            .collect();
        if found.is_empty() {
            return;
        }
        self.commit(manifest, durability, None, WriteClass::Critical, |record| {
            for (id, variables) in found {
                record.program_resume.add_variables(id, variables);
            }
        });
    }
}
