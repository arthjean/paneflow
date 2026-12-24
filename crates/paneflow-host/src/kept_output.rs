use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_config::schema::SessionId;

const MAX_PER_READER: usize = 4;
const MAX_BYTES_PER_READER: usize = paneflow_terminal_ghostty::MAX_SCREEN_OUTPUT_BYTES;
const MAX_BYTES: usize = 4 * MAX_BYTES_PER_READER;
const IDLE: Duration = Duration::from_secs(60);
const LIFETIME: Duration = Duration::from_secs(5 * 60);

struct Kept {
    id: u64,
    reader: String,
    session: SessionId,
    content: Arc<str>,
    made_at: Instant,
    read_at: Instant,
}

impl Kept {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.read_at) >= IDLE
            || now.saturating_duration_since(self.made_at) >= LIFETIME
    }
}

#[derive(Default)]
struct Shelf {
    last_id: u64,
    kept: VecDeque<Kept>,
}

#[derive(Default)]
pub(crate) struct KeptOutputs {
    shelf: Mutex<Shelf>,
}

impl KeptOutputs {
    pub(crate) fn keep(&self, reader: &str, session: &SessionId, content: Arc<str>) -> u64 {
        self.keep_at(reader, session, content, Instant::now())
    }

    fn keep_at(&self, reader: &str, session: &SessionId, content: Arc<str>, now: Instant) -> u64 {
        let mut shelf = self.shelf.lock().unwrap_or_else(PoisonError::into_inner);
        shelf.kept.retain(|kept| !kept.expired(now));
        shelf.last_id += 1;
        let id = shelf.last_id;
        shelf.kept.push_back(Kept {
            id,
            reader: reader.to_owned(),
            session: session.clone(),
            content,
            made_at: now,
            read_at: now,
        });
        let bytes = |of: Option<&str>, shelf: &Shelf| {
            shelf
                .kept
                .iter()
                .filter(|kept| of.is_none_or(|reader| kept.reader == reader))
                .fold((0, 0), |(count, bytes), kept| {
                    (count + 1, bytes + kept.content.len())
                })
        };
        loop {
            let (count, held) = bytes(Some(reader), &shelf);
            if count <= 1 || (count <= MAX_PER_READER && held <= MAX_BYTES_PER_READER) {
                break;
            }
            let oldest = shelf.kept.iter().position(|kept| kept.reader == reader);
            oldest.and_then(|oldest| shelf.kept.remove(oldest));
        }
        while shelf.kept.len() > 1 && bytes(None, &shelf).1 > MAX_BYTES {
            shelf.kept.pop_front();
        }
        id
    }

    pub(crate) fn read(
        &self,
        reader: &str,
        session: &SessionId,
        id: Option<u64>,
    ) -> Option<(u64, Arc<str>)> {
        self.read_at(reader, session, id, Instant::now())
    }

    fn read_at(
        &self,
        reader: &str,
        session: &SessionId,
        id: Option<u64>,
        now: Instant,
    ) -> Option<(u64, Arc<str>)> {
        let mut shelf = self.shelf.lock().unwrap_or_else(PoisonError::into_inner);
        shelf.kept.retain(|kept| !kept.expired(now));
        let kept = shelf.kept.iter_mut().rev().find(|kept| {
            kept.reader == reader
                && kept.session == *session
                && id.is_none_or(|wanted| wanted == kept.id)
        })?;
        kept.read_at = now;
        Some((kept.id, Arc::clone(&kept.content)))
    }

    pub(crate) fn sweep(&self) {
        let now = Instant::now();
        self.shelf
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kept
            .retain(|kept| !kept.expired(now));
    }
}

pub(crate) fn chunk(text: &str, start: usize, max_encoded: usize) -> &str {
    let rest = &text[start..];
    let mut encoded = 0;
    for (index, character) in rest.char_indices() {
        encoded += encoded_length(character);
        if encoded > max_encoded {
            return &rest[..index];
        }
    }
    rest
}

fn encoded_length(character: char) -> usize {
    match character {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        _ => character.len_utf8(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionId {
        SessionId::parse("123e4567-e89b-42d3-a456-426614174000").expect("a session id")
    }

    fn text(content: &str) -> Arc<str> {
        Arc::from(content)
    }

    #[test]
    fn an_output_is_read_only_by_the_caller_that_asked_for_it() {
        let outputs = KeptOutputs::default();
        let id = outputs.keep("pane:a", &session(), text("mine"));
        assert_eq!(
            outputs.read("pane:a", &session(), Some(id)),
            Some((id, text("mine")))
        );
        assert_eq!(outputs.read("pane:b", &session(), Some(id)), None);
        assert_eq!(outputs.read("pane:b", &session(), None), None);
        let other = SessionId::parse("223e4567-e89b-42d3-a456-426614174000").expect("a session id");
        assert_eq!(outputs.read("pane:a", &other, Some(id)), None);
        let newer = outputs.keep("pane:a", &session(), text("newer"));
        assert_eq!(
            outputs.read("pane:a", &session(), None),
            Some((newer, text("newer")))
        );
    }

    #[test]
    fn a_reader_keeps_its_four_newest_outputs_and_evicts_nobody_else() {
        let outputs = KeptOutputs::default();
        let other = outputs.keep("other", &session(), text("other"));
        let ids: Vec<u64> = (0..6)
            .map(|index| outputs.keep("me", &session(), text(&index.to_string())))
            .collect();
        let held = |reader, id| outputs.read(reader, &session(), Some(id)).is_some();
        assert_eq!(
            ids.iter().map(|id| held("me", *id)).collect::<Vec<_>>(),
            [false, false, true, true, true, true]
        );
        assert!(held("other", other));
    }

    #[test]
    fn an_output_ends_when_nobody_reads_it_and_at_its_age_limit() {
        let outputs = KeptOutputs::default();
        let start = Instant::now();
        let id = outputs.keep_at("me", &session(), text("x"), start);
        let read = |after: Duration| {
            outputs
                .read_at("me", &session(), Some(id), start + after)
                .is_some()
        };
        for minute in 0..5 {
            assert!(read(Duration::from_secs(minute * 59)));
        }
        assert!(!read(LIFETIME));
        let idle = outputs.keep_at("me", &session(), text("x"), start);
        assert_eq!(
            outputs.read_at("me", &session(), Some(idle), start + IDLE),
            None
        );
    }

    #[test]
    fn chunks_follow_each_other_without_cutting_a_character_or_passing_the_limit() {
        let whole = "a\"é\n\u{1b}日本👩\u{200d}🚀\\\t\u{7f}end".repeat(30);
        for limit in [6, 7, 13, 100, 100_000] {
            let mut joined = String::new();
            while joined.len() < whole.len() {
                let part = chunk(&whole, joined.len(), limit);
                assert!(!part.is_empty());
                let encoded = serde_json::to_string(part).expect("json").len() - 2;
                assert!(encoded <= limit, "{encoded} over {limit}");
                joined.push_str(part);
            }
            assert_eq!(joined, whole);
        }
    }
}
