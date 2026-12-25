use std::collections::VecDeque;
use std::time::{Duration, Instant};

use paneflow_api::methods::announcements::ProgressState;

use crate::program_status::is_hidden_control;

pub const MAX_NOTIFICATIONS: usize = 3;
pub const NOTIFICATION_WINDOW: Duration = Duration::from_secs(60);
pub const COPY_INTERVAL: Duration = Duration::from_millis(250);
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
pub const REPEATED_PROGRESS_INTERVAL: Duration = Duration::from_secs(5);
pub const MAX_NOTIFICATION_CHARS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub state: ProgressState,
    pub percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramAnnouncement {
    Notification {
        title: String,
        body: String,
    },
    Copy {
        text: String,
        asked_at: Instant,
    },
    Progress {
        report: Progress,
        reported_at: Instant,
    },
}

#[derive(Debug)]
struct Waiting<T> {
    value: T,
    since: Instant,
}

#[derive(Debug, Default)]
pub struct AnnouncementFeed {
    accepted: VecDeque<(Instant, String, String)>,
    ready: Vec<ProgramAnnouncement>,
    copy: Option<Waiting<String>>,
    copied_at: Option<Instant>,
    progress: Option<Waiting<Progress>>,
    shown: Option<(Instant, Progress)>,
}

fn shown_line(raw: &str) -> String {
    raw.chars()
        .filter(|c| !is_hidden_control(*c))
        .filter_map(|c| match c {
            '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(MAX_NOTIFICATION_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn copied_text(raw: &str) -> String {
    raw.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

impl AnnouncementFeed {
    pub fn notify(&mut self, title: &str, body: &str, now: Instant) {
        let (title, body) = (shown_line(title), shown_line(body));
        if title.is_empty() && body.is_empty() {
            return;
        }
        while self
            .accepted
            .front()
            .is_some_and(|(at, ..)| now.duration_since(*at) >= NOTIFICATION_WINDOW)
        {
            self.accepted.pop_front();
        }
        let told = self
            .accepted
            .iter()
            .any(|(_, before, text)| *before == title && *text == body);
        if told || self.accepted.len() >= MAX_NOTIFICATIONS {
            return;
        }
        self.accepted.push_back((now, title.clone(), body.clone()));
        self.ready
            .push(ProgramAnnouncement::Notification { title, body });
    }

    pub fn copy(&mut self, text: &str, now: Instant) {
        self.copy = Some(Waiting {
            value: copied_text(text),
            since: now,
        });
    }

    pub fn progress(&mut self, state: ProgressState, percent: Option<u8>, now: Instant) {
        self.progress = Some(Waiting {
            value: Progress {
                state,
                percent: percent.map(|percent| percent.min(100)),
            },
            since: now,
        });
        self.forget_an_end_nobody_waits_for();
    }

    fn forget_an_end_nobody_waits_for(&mut self) {
        let ends = self
            .progress
            .as_ref()
            .is_some_and(|waiting| waiting.value.state == ProgressState::Remove);
        let shows = self
            .shown
            .is_some_and(|(_, shown)| shown.state != ProgressState::Remove);
        if ends && !shows {
            self.progress = None;
        }
    }

    fn copy_due(&self) -> Option<Instant> {
        let waiting = self.copy.as_ref()?;
        Some(
            self.copied_at
                .map_or(waiting.since, |last| last + COPY_INTERVAL),
        )
    }

    fn progress_due(&self) -> Option<Instant> {
        let waiting = self.progress.as_ref()?;
        Some(self.shown.map_or(waiting.since, |(at, shown)| {
            at + if shown == waiting.value {
                REPEATED_PROGRESS_INTERVAL
            } else {
                PROGRESS_INTERVAL
            }
        }))
    }

    pub fn due_at(&self) -> Option<Instant> {
        [self.copy_due(), self.progress_due()]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn release(&mut self, now: Instant) -> Vec<ProgramAnnouncement> {
        if self.copy_due().is_some_and(|due| due <= now) {
            self.release_the_copy(now);
        }
        if self.progress_due().is_some_and(|due| due <= now) {
            self.release_the_progress(now);
        }
        std::mem::take(&mut self.ready)
    }

    pub fn finish(&mut self, now: Instant) -> Vec<ProgramAnnouncement> {
        self.release_the_copy(now);
        self.progress(ProgressState::Remove, None, now);
        self.release_the_progress(now);
        std::mem::take(&mut self.ready)
    }

    fn release_the_copy(&mut self, now: Instant) {
        if let Some(waiting) = self.copy.take() {
            self.copied_at = Some(now);
            self.ready.push(ProgramAnnouncement::Copy {
                text: waiting.value,
                asked_at: waiting.since,
            });
        }
    }

    fn release_the_progress(&mut self, now: Instant) {
        if let Some(waiting) = self.progress.take() {
            self.shown = Some((now, waiting.value));
            self.ready.push(ProgramAnnouncement::Progress {
                report: waiting.value,
                reported_at: waiting.since,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress_of(released: &[ProgramAnnouncement]) -> Vec<(ProgressState, Option<u8>)> {
        released
            .iter()
            .filter_map(|told| match told {
                ProgramAnnouncement::Progress { report, .. } => {
                    Some((report.state, report.percent))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_flood_of_notifications_leaves_three_a_minute_and_the_same_text_once() {
        let mut feed = AnnouncementFeed::default();
        let start = Instant::now();
        for turn in 0..10_000 {
            feed.notify("build", "done", start);
            feed.notify("build", &format!("step {turn}"), start);
        }
        assert_eq!(feed.release(start).len(), MAX_NOTIFICATIONS);
        let later = start + NOTIFICATION_WINDOW;
        feed.notify("build", "done", later - Duration::from_secs(1));
        assert!(feed.release(later).is_empty());
        feed.notify("build", "done", later);
        assert_eq!(feed.release(later).len(), 1);
    }

    #[test]
    fn a_notification_keeps_no_control_character_and_no_more_than_its_share_of_text() {
        let mut feed = AnnouncementFeed::default();
        let now = Instant::now();
        feed.notify(
            "a\u{1b}[31m\u{202e}b\u{200b}\u{7}",
            &format!("line\none\u{9b}{}", "x".repeat(2_000)),
            now,
        );
        feed.notify("\u{1b}\u{202e}", " \n", now);
        let released = feed.release(now);
        let [ProgramAnnouncement::Notification { title, body }] = released.as_slice() else {
            panic!("{released:?}");
        };
        assert_eq!(title, "a[31mb");
        assert!(body.starts_with("line onexx"), "{body}");
        assert_eq!(body.chars().count(), MAX_NOTIFICATION_CHARS);
    }

    #[test]
    fn a_burst_of_copies_leaves_at_a_bounded_rate_and_the_last_one_always_leaves() {
        let mut feed = AnnouncementFeed::default();
        let start = Instant::now();
        let mut released = Vec::new();
        for turn in 0..1_000_u32 {
            let now = start + Duration::from_millis(u64::from(turn));
            feed.copy(&format!("copy\u{1b} {turn}\r\n\t"), now);
            released.extend(feed.release(now));
        }
        assert_eq!(released.len(), 4);
        let due = feed.due_at().expect("the last copy waits");
        let asked_at = start + Duration::from_millis(999);
        assert_eq!(
            feed.release(due),
            [ProgramAnnouncement::Copy {
                text: "copy 999\n\t".into(),
                asked_at
            }]
        );
        assert_eq!(feed.due_at(), None);
    }

    #[test]
    fn progress_moves_at_a_bounded_rate_repeats_slowly_and_ends_once() {
        let mut feed = AnnouncementFeed::default();
        let start = Instant::now();
        feed.progress(ProgressState::Remove, None, start);
        assert!(feed.release(start).is_empty());
        for percent in 0..=100 {
            feed.progress(ProgressState::Set, Some(percent), start);
        }
        assert_eq!(
            progress_of(&feed.release(start)),
            [(ProgressState::Set, Some(100))]
        );
        feed.progress(ProgressState::Set, Some(100), start);
        assert_eq!(feed.due_at(), Some(start + REPEATED_PROGRESS_INTERVAL));
        feed.progress(ProgressState::Error, None, start);
        assert_eq!(feed.due_at(), Some(start + PROGRESS_INTERVAL));
        assert_eq!(
            progress_of(&feed.release(start + PROGRESS_INTERVAL)),
            [(ProgressState::Error, None)]
        );
        assert_eq!(
            progress_of(&feed.finish(start + PROGRESS_INTERVAL)),
            [(ProgressState::Remove, None)]
        );
        assert!(feed.finish(start + PROGRESS_INTERVAL).is_empty());
    }
}
