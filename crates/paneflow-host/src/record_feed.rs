use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use paneflow_api::methods::program_records::{
    ProgramRecordChanged, ProgramRecordRemoved, RecordNews, RecordRemovalReason,
};

pub const BURST: u32 = 64;
pub const REFILL_EVERY: Duration = Duration::from_micros(31_250);

#[derive(Debug)]
enum Outcome {
    Changed(Box<ProgramRecordChanged>),
    Removed(RecordRemovalReason),
}

#[derive(Debug)]
pub struct RecordFeed {
    allowance: u32,
    counted_at: Instant,
    told: BTreeSet<String>,
    waiting: BTreeMap<u64, (String, Outcome)>,
    places: BTreeMap<String, u64>,
    next_place: u64,
}

impl RecordFeed {
    pub fn new(now: Instant) -> Self {
        Self {
            allowance: BURST,
            counted_at: now,
            told: BTreeSet::new(),
            waiting: BTreeMap::new(),
            places: BTreeMap::new(),
            next_place: 0,
        }
    }

    pub fn note(&mut self, news: RecordNews, now: Instant) -> Vec<RecordNews> {
        match news {
            RecordNews::Changed(changed) => {
                self.wait(changed.id.clone(), Outcome::Changed(changed));
            }
            RecordNews::Removed(removed) => {
                for id in removed.ids {
                    if self.told.contains(&id) {
                        self.wait(id, Outcome::Removed(removed.reason));
                    } else if let Some(place) = self.places.remove(&id) {
                        self.waiting.remove(&place);
                    }
                }
            }
        }
        self.release(now)
    }

    pub fn due_at(&self) -> Option<Instant> {
        (!self.waiting.is_empty()).then(|| {
            if self.allowance > 0 {
                self.counted_at
            } else {
                self.counted_at + REFILL_EVERY
            }
        })
    }

    pub fn release(&mut self, now: Instant) -> Vec<RecordNews> {
        self.refill(now);
        let mut released = Vec::new();
        while self.allowance > 0
            && let Some(news) = self.take_next()
        {
            self.allowance -= 1;
            released.push(news);
        }
        released
    }

    pub fn release_all(&mut self) -> Vec<RecordNews> {
        std::iter::from_fn(|| self.take_next()).collect()
    }

    fn refill(&mut self, now: Instant) {
        let earned =
            now.saturating_duration_since(self.counted_at).as_nanos() / REFILL_EVERY.as_nanos();
        let Ok(earned) = u32::try_from(earned) else {
            self.allowance = BURST;
            self.counted_at = now;
            return;
        };
        self.allowance = self.allowance.saturating_add(earned).min(BURST);
        self.counted_at = if self.allowance == BURST {
            now
        } else {
            self.counted_at + REFILL_EVERY * earned
        };
    }

    fn wait(&mut self, id: String, outcome: Outcome) {
        let place = *self.places.entry(id.clone()).or_insert_with(|| {
            self.next_place += 1;
            self.next_place
        });
        self.waiting.insert(place, (id, outcome));
    }

    fn take_next(&mut self) -> Option<RecordNews> {
        let (id, outcome) = self.take_first()?;
        let reason = match outcome {
            Outcome::Changed(changed) => {
                self.told.insert(id);
                return Some(RecordNews::Changed(changed));
            }
            Outcome::Removed(reason) => reason,
        };
        self.told.remove(&id);
        let mut ids = vec![id];
        while let Some((_, (_, Outcome::Removed(next)))) = self.waiting.first_key_value()
            && *next == reason
            && let Some((id, _)) = self.take_first()
        {
            self.told.remove(&id);
            ids.push(id);
        }
        ids.sort_unstable();
        Some(RecordNews::Removed(ProgramRecordRemoved { ids, reason }))
    }

    fn take_first(&mut self) -> Option<(String, Outcome)> {
        let (_, first) = self.waiting.pop_first()?;
        self.places.remove(&first.0);
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::methods::program_records::{ProgramStatusRecord, RecordChangeReason};

    fn changed(id: &str, state: &str) -> RecordNews {
        RecordNews::Changed(Box::new(ProgramRecordChanged {
            id: id.into(),
            record: ProgramStatusRecord {
                id: id.into(),
                state: state.into(),
                kind: None,
                progress: None,
                app: String::new(),
                effective_app: String::new(),
                title: String::new(),
                message: String::new(),
                updated_at_ms: 1,
                generation: 1,
                owner: None,
            },
            reason: RecordChangeReason::Report,
        }))
    }

    fn removed(ids: &[&str], reason: RecordRemovalReason) -> RecordNews {
        RecordNews::Removed(ProgramRecordRemoved {
            ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            reason,
        })
    }

    fn spent(now: Instant) -> RecordFeed {
        let mut feed = RecordFeed::new(now);
        for turn in 0..BURST {
            let news = changed("told", &turn.to_string());
            assert_eq!(feed.note(news.clone(), now), [news]);
        }
        feed
    }

    #[test]
    fn a_burst_passes_untouched_and_then_only_the_last_state_of_each_id_waits() {
        let start = Instant::now();
        let mut feed = spent(start);
        for turn in 0..10_000 {
            assert!(feed.note(changed("a", &turn.to_string()), start).is_empty());
            assert!(feed.note(changed("b", "working"), start).is_empty());
        }
        let due = feed.due_at().unwrap();
        assert_eq!(due, start + REFILL_EVERY);
        assert_eq!(feed.release(due), [changed("a", "9999")]);
        assert_eq!(feed.release(due + REFILL_EVERY), [changed("b", "working")]);
        assert_eq!(feed.due_at(), None);
    }

    #[test]
    fn an_id_nobody_heard_of_leaves_without_a_word_and_a_known_one_is_removed_once() {
        let start = Instant::now();
        let mut feed = spent(start);
        let clear = RecordRemovalReason::Clear;
        assert!(feed.note(changed("short", "working"), start).is_empty());
        assert!(
            feed.note(removed(&["short", "told"], clear), start)
                .is_empty()
        );
        assert_eq!(feed.release_all(), [removed(&["told"], clear)]);
        assert!(feed.release_all().is_empty());
    }

    #[test]
    fn removals_of_one_cause_leave_together_and_a_later_report_wins_over_its_removal() {
        let start = Instant::now();
        let mut feed = RecordFeed::new(start);
        for id in ["c", "a", "b"] {
            assert_eq!(feed.note(changed(id, "working"), start).len(), 1);
        }
        while feed.allowance > 0 {
            feed.note(changed("told", "working"), start);
        }
        let prompt = RecordRemovalReason::Prompt;
        feed.note(removed(&["c"], prompt), start);
        feed.note(removed(&["b"], prompt), start);
        feed.note(removed(&["a"], RecordRemovalReason::Reset), start);
        feed.note(changed("a", "done"), start);
        assert_eq!(
            feed.release_all(),
            [removed(&["b", "c"], prompt), changed("a", "done")]
        );
    }

    #[test]
    fn endless_new_ids_wait_within_the_records_a_terminal_holds() {
        let start = Instant::now();
        let mut feed = RecordFeed::new(start);
        let held = 256;
        let mut heard = BTreeSet::new();
        let mut hear = |news: Vec<RecordNews>| {
            for news in news {
                match news {
                    RecordNews::Changed(changed) => assert!(heard.insert(changed.id)),
                    RecordNews::Removed(removed) => {
                        assert!(removed.ids.iter().all(|id| heard.remove(id)));
                    }
                }
            }
            heard.len()
        };
        for turn in 0_u32..50_000 {
            let now = start + Duration::from_micros(100) * turn;
            if turn >= held {
                let oldest = (turn - held).to_string();
                hear(feed.note(removed(&[&oldest], RecordRemovalReason::Evicted), now));
            }
            hear(feed.note(changed(&turn.to_string(), "working"), now));
            assert!(feed.waiting.len() <= 2 * held as usize, "{turn}");
        }
        assert_eq!(hear(feed.release_all()), held as usize);
    }
}
