use std::collections::BTreeMap;

use paneflow_api::methods::events::EventData;
use paneflow_api::methods::program_records::RecordNews;
use paneflow_config::schema::SessionId;
use paneflow_host::host::{Announced, ProgramFeed, ProgramNews};
use serde::Deserialize;
use serde_json::Value;

use crate::state::StateEvent;

#[derive(Debug, Default)]
pub struct ProgramFeeds {
    told: BTreeMap<SessionId, ProgramFeed>,
}

#[derive(Deserialize)]
struct Frame {
    session: SessionId,
    batch: u64,
    news: ProgramNews,
}

impl ProgramFeeds {
    pub fn apply(&mut self, frame: &Value) -> Vec<StateEvent> {
        let frame = match Frame::deserialize(frame) {
            Ok(frame) => frame,
            Err(error) => {
                log::error!("paneflow-serve: unreadable program news: {error}");
                return Vec::new();
            }
        };
        let told = self.told.entry(frame.session.clone()).or_default();
        if frame.batch <= told.batch {
            return Vec::new();
        }
        told.apply(frame.batch, &frame.news);
        events_of(&frame.session, frame.news)
    }

    pub fn catch_up(&mut self, rows: &[Value]) -> Vec<StateEvent> {
        let mut events = Vec::new();
        let mut told = BTreeMap::new();
        for row in rows {
            let Ok(session) = SessionId::deserialize(&row["session"]) else {
                continue;
            };
            let known = self.told.remove(&session).unwrap_or_default();
            let current = ProgramFeed::deserialize(&row["program_feed"]).unwrap_or_default();
            for news in current.news_since(&known) {
                events.extend(events_of(&session, news));
            }
            told.insert(session, current);
        }
        self.told = told;
        events
    }

    pub fn forget(&mut self, session: &SessionId) {
        self.told.remove(session);
    }
}

fn events_of(session: &SessionId, news: ProgramNews) -> Vec<StateEvent> {
    match news {
        ProgramNews::Resume(changed) => vec![EventData::TerminalProgramResumeChanged(changed)],
        ProgramNews::Status(all) => all
            .into_iter()
            .map(|news| match news {
                RecordNews::Changed(changed) => EventData::TerminalProgramRecordChanged(changed),
                RecordNews::Removed(removed) => EventData::TerminalProgramRecordRemoved(removed),
            })
            .collect(),
        ProgramNews::Announced(all) => all
            .into_iter()
            .map(|announced| match announced {
                Announced::Notification(asked) => EventData::TerminalDesktopNotification(asked),
                Announced::Clipboard(written) => EventData::TerminalClipboardWritten(written),
                Announced::Progress(report) => EventData::TerminalProgressReport(report),
            })
            .collect(),
    }
    .into_iter()
    .map(|data| StateEvent::new(session, data))
    .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SESSION: &str = "123e4567-e89b-42d3-a456-426614174000";

    fn record(id: &str, state: &str, at: u64) -> Value {
        json!({"id": id, "state": state, "updated_at_ms": at, "generation": 1})
    }

    fn frame(batch: u64, news: Value) -> Value {
        json!({"session": SESSION, "batch": batch, "news": {"status": [news]}})
    }

    fn changed(id: &str, state: &str, at: u64) -> Value {
        json!({"changed": {"id": id, "record": record(id, state, at), "reason": "report"}})
    }

    fn told(events: Vec<StateEvent>) -> Vec<Value> {
        events
            .into_iter()
            .map(|event| Value::Object(event.data.fields()))
            .collect()
    }

    #[test]
    fn a_reader_that_missed_news_hears_only_what_changed_and_never_the_same_batch_twice() {
        let mut feeds = ProgramFeeds::default();
        feeds.apply(&frame(1, changed("a", "working", 1)));
        feeds.apply(&frame(2, changed("b", "working", 2)));
        assert!(
            feeds
                .apply(&frame(2, changed("b", "working", 2)))
                .is_empty()
        );

        let row = json!({"session": SESSION, "program_feed": {
            "batch": 9,
            "records": {"a": record("a", "working", 1), "c": record("c", "done", 8)},
            "removals": [["b", "prompt"]],
            "resume": null,
        }});
        let events = told(feeds.catch_up(std::slice::from_ref(&row)));
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(
            events[0].to_string().contains(r#""ids":["b"]"#),
            "{events:?}"
        );
        assert!(
            events[0].to_string().contains(r#""reason":"prompt""#),
            "{events:?}"
        );
        assert!(events[1].to_string().contains(r#""id":"c""#), "{events:?}");

        assert!(feeds.catch_up(&[row]).is_empty());
        assert!(feeds.apply(&frame(9, changed("c", "done", 8))).is_empty());
        assert_eq!(
            told(feeds.apply(&frame(10, changed("c", "idle", 9)))).len(),
            1
        );
    }
}
