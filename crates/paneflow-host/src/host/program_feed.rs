use std::collections::{BTreeMap, VecDeque};

use paneflow_api::methods::program_records::{
    ProgramRecordRemoved, ProgramResumeChanged, ProgramResumeSummary, ProgramStatusRecord,
    RecordNews, RecordRemovalReason, ResumeChangeReason,
};
use paneflow_config::schema::{SessionGeneration, SessionId};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::announcement_book::{Announced, AnnouncedSoFar};
use super::{HostError, SessionHost, SessionManifest};

pub const PROGRAM_NEWS_FRAME: &str = "program_news";
const REMEMBERED_REMOVALS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramNews {
    Status(Vec<RecordNews>),
    Resume(ProgramResumeChanged),
    Announced(Vec<Announced>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramFeed {
    pub batch: u64,
    pub records: BTreeMap<String, ProgramStatusRecord>,
    pub removals: VecDeque<(String, RecordRemovalReason)>,
    pub resume: Option<ProgramResumeChanged>,
    #[serde(default)]
    pub announced: AnnouncedSoFar,
}

impl ProgramFeed {
    pub fn apply(&mut self, batch: u64, news: &ProgramNews) {
        self.batch = batch;
        match news {
            ProgramNews::Resume(changed) => self.resume = Some(changed.clone()),
            ProgramNews::Status(all) => all.iter().for_each(|news| self.apply_record(news)),
            ProgramNews::Announced(all) => {
                all.iter()
                    .for_each(|announced| self.announced.apply(announced));
            }
        }
    }

    fn apply_record(&mut self, news: &RecordNews) {
        match news {
            RecordNews::Changed(changed) => {
                self.forget_removal(&changed.id);
                self.records
                    .insert(changed.id.clone(), changed.record.clone());
            }
            RecordNews::Removed(removed) => {
                for id in &removed.ids {
                    self.records.remove(id);
                    self.forget_removal(id);
                    if self.removals.len() >= REMEMBERED_REMOVALS {
                        self.removals.pop_front();
                    }
                    self.removals.push_back((id.clone(), removed.reason));
                }
            }
        }
    }

    fn forget_removal(&mut self, id: &str) {
        self.removals.retain(|(removed, _)| removed != id);
    }

    pub fn news_since(&self, known: &Self) -> Vec<ProgramNews> {
        use paneflow_api::methods::program_records::{ProgramRecordChanged, RecordChangeReason};
        let mut by_reason: Vec<ProgramRecordRemoved> = Vec::new();
        for id in known.records.keys() {
            if self.records.contains_key(id) {
                continue;
            }
            let reason = self
                .removals
                .iter()
                .find(|(removed, _)| removed == id)
                .map_or(RecordRemovalReason::Clear, |(_, reason)| *reason);
            match by_reason.iter_mut().find(|group| group.reason == reason) {
                Some(group) => group.ids.push(id.clone()),
                None => by_reason.push(ProgramRecordRemoved {
                    ids: vec![id.clone()],
                    reason,
                }),
            }
        }
        let mut changed: Vec<&ProgramStatusRecord> = self
            .records
            .iter()
            .filter(|(id, record)| known.records.get(*id) != Some(*record))
            .map(|(_, record)| record)
            .collect();
        changed.sort_by_key(|record| record.updated_at_ms);
        let status: Vec<RecordNews> = by_reason
            .into_iter()
            .map(RecordNews::Removed)
            .chain(changed.into_iter().map(|record| {
                RecordNews::Changed(Box::new(ProgramRecordChanged {
                    id: record.id.clone(),
                    record: record.clone(),
                    reason: RecordChangeReason::Report,
                }))
            }))
            .collect();
        let mut news = Vec::new();
        if !status.is_empty() {
            news.push(ProgramNews::Status(status));
        }
        if let Some(resume) = &self.resume
            && known.resume.as_ref().map(|known| &known.records) != Some(&resume.records)
        {
            news.push(ProgramNews::Resume(resume.clone()));
        }
        let announced = self.announced.since(&known.announced);
        if !announced.is_empty() {
            news.push(ProgramNews::Announced(announced));
        }
        news
    }
}

impl SessionHost {
    pub(super) fn publish_record_news(
        &self,
        session: &SessionId,
        generation: SessionGeneration,
        news: Vec<RecordNews>,
    ) {
        self.publish_program_news(
            session,
            |manifest| manifest.generation == generation,
            ProgramNews::Status(news),
        );
    }

    pub(super) fn publish_resume_news(
        &self,
        session: &SessionId,
        records: Vec<ProgramResumeSummary>,
        reason: ResumeChangeReason,
    ) {
        self.publish_program_news(
            session,
            |_| true,
            ProgramNews::Resume(ProgramResumeChanged { records, reason }),
        );
    }

    fn publish_program_news(
        &self,
        session: &SessionId,
        applies: impl FnOnce(&SessionManifest) -> bool,
        news: ProgramNews,
    ) {
        self.publish_news_with(session, applies, || news);
    }

    pub(super) fn publish_news_with(
        &self,
        session: &SessionId,
        applies: impl FnOnce(&SessionManifest) -> bool,
        news: impl FnOnce() -> ProgramNews,
    ) {
        let sessions = self.lock_sessions();
        let current = sessions.get(session).is_some_and(|record| {
            applies(
                &record
                    .manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        });
        if current {
            self.relay_program_news(session, &news());
        }
    }

    fn relay_program_news(&self, session: &SessionId, news: &ProgramNews) {
        let mut feeds = self.lock_program_feeds();
        let feed = feeds.entry(session.clone()).or_default();
        let batch = feed.batch + 1;
        feed.apply(batch, news);
        self.agent_bus.broadcast(&json!({
            "type": PROGRAM_NEWS_FRAME,
            "session": session,
            "batch": batch,
            "news": news,
        }));
    }

    pub(super) fn reset_program_records(&self, session: &SessionId) {
        let ids: Vec<String> = self
            .lock_program_feeds()
            .get(session)
            .map(|feed| feed.records.keys().cloned().collect())
            .unwrap_or_default();
        if !ids.is_empty() {
            self.relay_program_news(
                session,
                &ProgramNews::Status(vec![RecordNews::Removed(ProgramRecordRemoved {
                    ids,
                    reason: RecordRemovalReason::Reset,
                })]),
            );
        }
        if let Some(ended) = self.end_announced_progress(session) {
            self.relay_program_news(session, &ended);
        }
    }

    pub(super) fn program_feed(&self, session: &SessionId) -> Option<ProgramFeed> {
        self.lock_program_feeds().get(session).cloned()
    }

    pub(super) fn forget_program_feed(&self, session: &SessionId) {
        self.lock_program_feeds().remove(session);
        self.forget_announcements(session);
    }

    pub fn program_records(
        &self,
        session: &SessionId,
    ) -> Result<Vec<ProgramStatusRecord>, HostError> {
        if !self.lock_sessions().contains_key(session) {
            return Err(HostError::SessionNotFound(session.clone()));
        }
        Ok(self
            .program_feed(session)
            .map(|feed| feed.records.into_values().collect())
            .unwrap_or_default())
    }

    fn lock_program_feeds(&self) -> std::sync::MutexGuard<'_, BTreeMap<SessionId, ProgramFeed>> {
        self.program_feeds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::methods::program_records::{ProgramRecordChanged, RecordChangeReason};

    fn changed(id: &str) -> RecordNews {
        RecordNews::Changed(Box::new(ProgramRecordChanged {
            id: id.into(),
            record: serde_json::from_value(
                json!({"id": id, "state": "done", "updated_at_ms": 1, "generation": 1}),
            )
            .unwrap(),
            reason: RecordChangeReason::Report,
        }))
    }

    fn removed(id: &str, reason: RecordRemovalReason) -> RecordNews {
        RecordNews::Removed(ProgramRecordRemoved {
            ids: vec![id.into()],
            reason,
        })
    }

    #[test]
    fn a_full_memory_of_removals_forgets_the_oldest_and_keeps_the_reason_of_the_others() {
        let mut feed = ProgramFeed::default();
        let mut batch = 0;
        let mut hear = |feed: &mut ProgramFeed, news| {
            batch += 1;
            feed.apply(batch, &ProgramNews::Status(vec![news]));
        };
        for turn in 1..REMEMBERED_REMOVALS {
            hear(
                &mut feed,
                removed(&format!("old{turn}"), RecordRemovalReason::Evicted),
            );
        }
        hear(&mut feed, changed("a"));
        let known = feed.clone();
        hear(&mut feed, removed("a", RecordRemovalReason::Prompt));
        for turn in 1..REMEMBERED_REMOVALS {
            hear(
                &mut feed,
                removed(&format!("new{turn}"), RecordRemovalReason::Evicted),
            );
        }
        assert_eq!(
            feed.news_since(&known),
            [ProgramNews::Status(vec![removed(
                "a",
                RecordRemovalReason::Prompt
            )])]
        );
    }
}
