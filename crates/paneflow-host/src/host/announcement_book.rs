use std::collections::{BTreeMap, VecDeque};
use std::sync::Weak;
use std::time::{Duration, Instant};

use paneflow_api::methods::announcements::{
    ClipboardWritten, DesktopNotification, HeldCopy, HeldProgress, ProgressReport, ProgressState,
    TerminalAnnouncements,
};
use paneflow_config::schema::{SessionGeneration, SessionId};
use serde::{Deserialize, Serialize};

use super::program_feed::ProgramNews;
use super::{HostError, SessionHost};
use crate::announcement_feed::{MAX_NOTIFICATIONS, ProgramAnnouncement};

pub const SHOWN_WITHIN: Duration = Duration::from_secs(60);
const COPY_KEPT_FOR: Duration = Duration::from_secs(60);
const REMEMBERED_NOTIFICATIONS: usize = 8;
const REMEMBERED_TAKES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take<'a> {
    Nothing,
    Once,
    Repeatable(&'a str),
    Held(Hold<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hold<'a> {
    pub client: &'a str,
    pub process: Option<u32>,
    pub id: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked<'a> {
    pub take: Take<'a>,
    pub hold: Option<&'a str>,
    pub shown: &'a [u64],
    pub gives_back: bool,
}

impl<'a> From<Take<'a>> for Asked<'a> {
    fn from(take: Take<'a>) -> Self {
        Self {
            take,
            hold: match take {
                Take::Held(hold) => Some(hold.id),
                _ => None,
            },
            shown: &[],
            gives_back: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Announced {
    Notification(DesktopNotification),
    Clipboard(ClipboardWritten),
    Progress(ProgressReport),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncedSoFar {
    last_id: u64,
    notifications: VecDeque<DesktopNotification>,
    copy: Option<ClipboardWritten>,
    progress: Option<ProgressReport>,
}

impl AnnouncedSoFar {
    pub(super) fn apply(&mut self, announced: &Announced) {
        match announced {
            Announced::Notification(notification) => {
                self.last_id = notification.id;
                if self.notifications.len() == REMEMBERED_NOTIFICATIONS {
                    self.notifications.pop_front();
                }
                self.notifications.push_back(notification.clone());
            }
            Announced::Clipboard(copy) => {
                self.last_id = copy.id;
                self.copy = Some(ClipboardWritten {
                    text: None,
                    ..copy.clone()
                });
            }
            Announced::Progress(report) => self.progress = Some(*report),
        }
    }

    pub(super) fn since(&self, known: &Self) -> Vec<Announced> {
        let shows = |told: &Self| {
            told.progress
                .is_some_and(|report| report.state != ProgressState::Remove)
        };
        let notifications = self
            .notifications
            .iter()
            .filter(|notification| notification.id > known.last_id)
            .cloned()
            .map(Announced::Notification);
        let copy = self
            .copy
            .iter()
            .filter(|copy| copy.id > known.last_id)
            .cloned()
            .map(Announced::Clipboard);
        let progress = self
            .progress
            .filter(|_| self.progress != known.progress && (shows(self) || shows(known)))
            .map(Announced::Progress);
        notifications.chain(copy).chain(progress).collect()
    }
}

#[derive(Debug)]
struct Copied {
    id: u64,
    text: String,
    asked_at: Instant,
}

#[derive(Debug)]
struct Holder {
    since: Instant,
    client: String,
    process: Option<u32>,
    id: String,
}

#[derive(Debug)]
struct Waiting {
    notification: DesktopNotification,
    holder: Option<Holder>,
}

impl Waiting {
    fn is_held_by(&self, id: &str) -> bool {
        self.holder.as_ref().is_some_and(|holder| holder.id == id)
    }
}

#[derive(Debug, Default)]
pub(super) struct AnnouncementBook {
    last_id: u64,
    waiting: VecDeque<Waiting>,
    taken: VecDeque<(String, Vec<DesktopNotification>)>,
    copy: Option<Copied>,
    progress: Option<(ProgressReport, Instant)>,
}

fn age_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

impl AnnouncementBook {
    fn next_id(&mut self, now_ms: u64) -> u64 {
        self.last_id = now_ms.max(self.last_id + 1);
        self.last_id
    }

    fn note(&mut self, announcement: ProgramAnnouncement, now_ms: u64) -> Announced {
        match announcement {
            ProgramAnnouncement::Notification { title, body } => {
                let notification = DesktopNotification {
                    id: self.next_id(now_ms),
                    title,
                    body,
                };
                if self.waiting.len() == MAX_NOTIFICATIONS {
                    self.waiting.pop_front();
                }
                self.waiting.push_back(Waiting {
                    notification: notification.clone(),
                    holder: None,
                });
                Announced::Notification(notification)
            }
            ProgramAnnouncement::Copy { text, asked_at } => {
                let id = self.next_id(now_ms);
                let written = ClipboardWritten::of(id, &text);
                self.copy = Some(Copied { id, text, asked_at });
                Announced::Clipboard(written)
            }
            ProgramAnnouncement::Progress {
                report,
                reported_at,
            } => {
                let report = ProgressReport {
                    state: report.state,
                    progress: report.percent,
                    id: self.next_id(now_ms),
                };
                self.progress =
                    (report.state != ProgressState::Remove).then_some((report, reported_at));
                Announced::Progress(report)
            }
        }
    }

    fn drop_an_expired_copy(&mut self) -> Option<Duration> {
        self.copy
            .take_if(|copy| copy.asked_at.elapsed() >= COPY_KEPT_FOR);
        self.copy
            .as_ref()
            .map(|copy| COPY_KEPT_FOR.saturating_sub(copy.asked_at.elapsed()))
    }

    fn end_progress(&mut self, now_ms: u64) -> Option<Announced> {
        self.progress.take()?;
        Some(Announced::Progress(ProgressReport {
            state: ProgressState::Remove,
            progress: None,
            id: self.next_id(now_ms),
        }))
    }

    fn free(&self) -> Vec<DesktopNotification> {
        self.waiting
            .iter()
            .filter(|waiting| waiting.holder.is_none())
            .map(|waiting| waiting.notification.clone())
            .collect()
    }

    fn take_for_good(&mut self) -> Vec<DesktopNotification> {
        let given = self.free();
        self.waiting.retain(|waiting| waiting.holder.is_some());
        given
    }

    fn take_held(&mut self, hold: Hold<'_>) -> Vec<DesktopNotification> {
        self.waiting
            .iter_mut()
            .filter(|waiting| waiting.holder.is_none() || waiting.is_held_by(hold.id))
            .map(|waiting| {
                let since = waiting.holder.as_ref().map(|holder| holder.since);
                waiting.holder = Some(Holder {
                    since: since.unwrap_or_else(Instant::now),
                    client: hold.client.to_owned(),
                    process: hold.process,
                    id: hold.id.to_owned(),
                });
                waiting.notification.clone()
            })
            .collect()
    }

    fn settle(&mut self, asked: &Asked<'_>, has_left: &dyn Fn(&str, Option<u32>) -> bool) {
        self.waiting
            .retain(|waiting| !asked.shown.contains(&waiting.notification.id));
        for waiting in &mut self.waiting {
            let given_back =
                asked.gives_back && asked.hold.is_some_and(|id| waiting.is_held_by(id));
            waiting.holder.take_if(|holder| {
                given_back
                    || holder.since.elapsed() >= SHOWN_WITHIN
                    || has_left(&holder.client, holder.process)
            });
        }
    }

    fn take_repeatably(&mut self, id: &str) -> Vec<DesktopNotification> {
        if let Some((_, given)) = self.taken.iter().find(|(known, _)| known == id) {
            return given.clone();
        }
        if self.taken.len() == REMEMBERED_TAKES {
            self.taken.pop_front();
        }
        let given = self.take_for_good();
        self.taken.push_back((id.to_owned(), given.clone()));
        given
    }

    fn read(
        &mut self,
        asked: &Asked<'_>,
        has_left: &dyn Fn(&str, Option<u32>) -> bool,
        owner: Option<String>,
    ) -> TerminalAnnouncements {
        self.drop_an_expired_copy();
        self.settle(asked, has_left);
        TerminalAnnouncements {
            notifications: match asked.take {
                Take::Nothing => self.free(),
                Take::Once => self.take_for_good(),
                Take::Repeatable(id) => self.take_repeatably(id),
                Take::Held(hold) => self.take_held(hold),
            },
            held: self.waiting.iter().any(|waiting| {
                waiting.holder.is_some() && !asked.hold.is_some_and(|id| waiting.is_held_by(id))
            }),
            copy: self.copy.as_ref().map(|copy| HeldCopy {
                id: copy.id,
                text: copy.text.clone(),
                bytes: copy.text.len(),
                age_ms: age_ms(copy.asked_at),
            }),
            progress: self.progress.map(|(report, reported_at)| HeldProgress {
                report,
                age_ms: age_ms(reported_at),
            }),
            owner,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct AnnouncementBooks {
    of: BTreeMap<SessionId, AnnouncementBook>,
    expiry_runs: bool,
}

impl AnnouncementBooks {
    fn drop_expired_copies(&mut self) -> Option<Duration> {
        self.of
            .values_mut()
            .filter_map(AnnouncementBook::drop_an_expired_copy)
            .min()
    }
}

fn expire_copies(host: &Weak<SessionHost>) {
    loop {
        let next = {
            let Some(host) = host.upgrade() else {
                return;
            };
            let mut books = host.lock_announcements();
            let next = books.drop_expired_copies();
            books.expiry_runs = next.is_some();
            next
        };
        let Some(next) = next else {
            return;
        };
        std::thread::sleep(next);
    }
}

impl SessionHost {
    pub(super) fn publish_announcements(
        &self,
        session: &SessionId,
        generation: SessionGeneration,
        announcements: Vec<ProgramAnnouncement>,
    ) {
        let copies = announcements
            .iter()
            .any(|announcement| matches!(announcement, ProgramAnnouncement::Copy { .. }));
        self.publish_news_with(
            session,
            |manifest| manifest.generation == generation,
            || {
                let mut books = self.lock_announcements();
                let book = books.of.entry(session.clone()).or_default();
                let now_ms = crate::manifest::now_ms();
                ProgramNews::Announced(
                    announcements
                        .into_iter()
                        .map(|announcement| book.note(announcement, now_ms))
                        .collect(),
                )
            },
        );
        if copies {
            self.expire_copies_on_time();
        }
    }

    fn expire_copies_on_time(&self) {
        if std::mem::replace(&mut self.lock_announcements().expiry_runs, true) {
            return;
        }
        let host = self.weak_self();
        let spawned = std::thread::Builder::new()
            .name("paneflow-host-copies".into())
            .spawn(move || expire_copies(&host));
        if let Err(error) = spawned {
            log::warn!("paneflow-host: cannot start the thread that forgets copies: {error}");
            self.lock_announcements().expiry_runs = false;
        }
    }

    pub(super) fn end_announced_progress(&self, session: &SessionId) -> Option<ProgramNews> {
        let ended = self
            .lock_announcements()
            .of
            .get_mut(session)?
            .end_progress(crate::manifest::now_ms())?;
        Some(ProgramNews::Announced(vec![ended]))
    }

    pub(super) fn forget_announcements(&self, session: &SessionId) {
        self.lock_announcements().of.remove(session);
    }

    pub fn announcements(
        &self,
        session: &SessionId,
        asked: &Asked<'_>,
    ) -> Result<TerminalAnnouncements, HostError> {
        let owner = self
            .lock_sessions()
            .get(session)
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))?
            .size()
            .owner;
        let shared = self.control_shared();
        let has_left = |client: &str, process: Option<u32>| shared.client_has_left(client, process);
        Ok(match self.lock_announcements().of.get_mut(session) {
            Some(book) => book.read(asked, &has_left, owner),
            None => TerminalAnnouncements {
                owner,
                ..TerminalAnnouncements::default()
            },
        })
    }

    fn lock_announcements(&self) -> std::sync::MutexGuard<'_, AnnouncementBooks> {
        self.announcements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::announcement_feed::Progress;

    fn notification(body: &str) -> ProgramAnnouncement {
        ProgramAnnouncement::Notification {
            title: "build".into(),
            body: body.into(),
        }
    }

    fn read<'a>(book: &mut AnnouncementBook, asked: impl Into<Asked<'a>>) -> TerminalAnnouncements {
        book.read(&asked.into(), &|_, _| false, None)
    }

    fn bodies(read: &TerminalAnnouncements) -> Vec<&str> {
        read.notifications
            .iter()
            .map(|notification| notification.body.as_str())
            .collect()
    }

    #[test]
    fn a_notification_is_read_by_all_and_taken_by_one() {
        let mut book = AnnouncementBook::default();
        book.note(notification("one"), 10);
        book.note(notification("two"), 10);
        assert_eq!(bodies(&read(&mut book, Take::Nothing)), ["one", "two"]);
        assert_eq!(bodies(&read(&mut book, Take::Once)), ["one", "two"]);
        assert!(read(&mut book, Take::Once).notifications.is_empty());
        for body in ["three", "four", "five", "six"] {
            book.note(notification(body), 10);
        }
        assert_eq!(
            bodies(&read(&mut book, Take::Once)),
            ["four", "five", "six"]
        );
    }

    #[test]
    fn a_repeated_take_gives_the_same_notifications_and_takes_no_other() {
        let mut book = AnnouncementBook::default();
        book.note(notification("one"), 10);
        assert_eq!(bodies(&read(&mut book, Take::Repeatable("a"))), ["one"]);
        book.note(notification("two"), 10);
        assert_eq!(bodies(&read(&mut book, Take::Repeatable("a"))), ["one"]);
        assert_eq!(bodies(&read(&mut book, Take::Nothing)), ["two"]);
        assert_eq!(bodies(&read(&mut book, Take::Repeatable("b"))), ["two"]);
        for turn in 0..REMEMBERED_TAKES - 1 {
            read(&mut book, Take::Repeatable(&turn.to_string()));
        }
        assert_eq!(bodies(&read(&mut book, Take::Repeatable("b"))), ["two"]);
        assert!(bodies(&read(&mut book, Take::Repeatable("a"))).is_empty());
        assert_eq!(book.taken.len(), REMEMBERED_TAKES);
    }

    fn held_by<'a>(client: &'a str, id: &'a str) -> Take<'a> {
        Take::Held(Hold {
            client,
            process: None,
            id,
        })
    }

    #[test]
    fn a_held_notification_is_for_its_holder_until_shown_given_back_or_left_behind() {
        let mut book = AnnouncementBook::default();
        for (at, body) in [(10, "one"), (20, "two")] {
            book.note(notification(body), at);
        }
        let held = read(&mut book, held_by("first", "a"));
        assert_eq!(bodies(&held), ["one", "two"]);
        assert!(!held.held, "a client is not told of its own hold");
        for take in [
            Take::Nothing,
            Take::Once,
            Take::Repeatable("old"),
            held_by("second", "b"),
        ] {
            let other = read(&mut book, take);
            assert!(other.notifications.is_empty(), "{take:?}");
            assert!(other.held, "{take:?}");
        }
        let shown = Asked {
            shown: &[10],
            hold: Some("a"),
            ..Take::Nothing.into()
        };
        assert!(!read(&mut book, shown).held);
        assert_eq!(bodies(&read(&mut book, held_by("back", "a"))), ["two"]);

        let left = |client: &str, _: Option<u32>| client == "back";
        let next = book.read(&held_by("second", "b").into(), &left, None);
        assert_eq!(bodies(&next), ["two"]);
        let gives_back = |id| Asked {
            hold: Some(id),
            gives_back: true,
            ..Take::Nothing.into()
        };
        assert!(bodies(&read(&mut book, gives_back("a"))).is_empty());
        assert_eq!(bodies(&read(&mut book, gives_back("b"))), ["two"]);
        assert_eq!(bodies(&read(&mut book, Take::Once)), ["two"]);
        assert!(!read(&mut book, Take::Nothing).held);
    }

    #[test]
    fn a_holder_that_stays_and_never_shows_a_notification_loses_it_after_a_minute() {
        let mut book = AnnouncementBook::default();
        book.note(notification("one"), 10);
        read(&mut book, held_by("frozen", "a"));
        assert!(read(&mut book, held_by("other", "b")).held);
        let holder = book.waiting[0].holder.as_mut().unwrap();
        holder.since = holder.since.checked_sub(SHOWN_WITHIN).unwrap();
        let next = read(&mut book, held_by("other", "b"));
        assert_eq!(bodies(&next), ["one"]);
        assert!(read(&mut book, held_by("frozen", "a")).held);
    }

    #[test]
    fn a_copy_is_forgotten_after_a_minute_and_a_large_one_is_only_named_in_its_event() {
        let mut book = AnnouncementBook::default();
        let now = Instant::now();
        let text = "x".repeat(5_000);
        let told = book.note(
            ProgramAnnouncement::Copy {
                text: text.clone(),
                asked_at: now,
            },
            10,
        );
        let expected = ClipboardWritten {
            id: 10,
            text: None,
            bytes: 5_000,
        };
        assert_eq!(told, Announced::Clipboard(expected));
        assert_eq!(read(&mut book, Take::Once).copy.unwrap().text, text);
        book.copy.as_mut().unwrap().asked_at = now.checked_sub(COPY_KEPT_FOR).unwrap();
        assert_eq!(read(&mut book, Take::Nothing).copy, None);
        assert!(book.copy.is_none());
    }

    #[test]
    fn a_copy_nobody_reads_is_dropped_on_time() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            &home.path().join("host.sock"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let copy = |text: &str, left: Duration| {
            let session = SessionId::new();
            host.lock_announcements()
                .of
                .entry(session.clone())
                .or_default()
                .note(
                    ProgramAnnouncement::Copy {
                        text: text.into(),
                        asked_at: Instant::now().checked_sub(COPY_KEPT_FOR - left).unwrap(),
                    },
                    10,
                );
            host.expire_copies_on_time();
            session
        };
        let secret = copy("secret", Duration::from_millis(200));
        let recent = copy("recent", COPY_KEPT_FOR);
        let holds = |session: &SessionId| host.lock_announcements().of[session].copy.is_some();
        let deadline = Instant::now() + Duration::from_secs(30);
        while holds(&secret) {
            assert!(
                Instant::now() < deadline,
                "the expired copy stays in memory"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(holds(&recent));
    }

    #[test]
    fn what_a_reader_remembers_of_a_copy_never_holds_its_text() {
        let mut so_far = AnnouncedSoFar::default();
        so_far.apply(&Announced::Clipboard(ClipboardWritten::of(3, "secret")));
        let told = so_far.since(&AnnouncedSoFar::default());
        let without_text = ClipboardWritten {
            id: 3,
            text: None,
            bytes: 6,
        };
        assert_eq!(told, [Announced::Clipboard(without_text)]);
    }

    #[test]
    fn a_later_progress_has_a_higher_id_when_the_clock_goes_back() {
        let mut book = AnnouncementBook::default();
        let report = |state, percent| ProgramAnnouncement::Progress {
            report: Progress { state, percent },
            reported_at: Instant::now(),
        };
        let told = [
            book.note(report(ProgressState::Set, Some(40)), 9_000),
            book.note(report(ProgressState::Set, Some(70)), 10),
            book.end_progress(5).unwrap(),
        ];
        let ids = told.map(|told| match told {
            Announced::Progress(report) => report.id,
            other => panic!("{other:?}"),
        });
        assert!(
            ids.is_sorted_by(|earlier, later| earlier < later),
            "{ids:?}"
        );
    }

    #[test]
    fn a_reader_that_lost_frames_hears_only_what_it_missed() {
        let mut book = AnnouncementBook::default();
        let mut now = AnnouncedSoFar::default();
        now.apply(&book.note(notification("one"), 10));
        let known = now.clone();
        now.apply(&book.note(notification("two"), 10));
        let missed = now.since(&known);
        assert!(
            matches!(missed.as_slice(), [Announced::Notification(two)] if two.body == "two"),
            "{missed:?}"
        );
        assert!(now.since(&now).is_empty());
    }
}
