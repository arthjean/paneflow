use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use paneflow_api::history::{Layouts, SharedLayouts};
use paneflow_api::methods::events::{
    EVENTS_FOLLOW, Event, EventData, EventIds, PublishedEvent, check_event,
};
use paneflow_plugin::protocol::CONTROL_PENDING_EVENTS;
use paneflow_script::action_lifetime::ActionLifetime;

pub const RING_CAPACITY: usize = 1024;
const RECORD_EVENTS_KEPT_WHEN_FULL: usize = RING_CAPACITY / 2;

pub const MAX_FOLLOWER_BACKLOG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Logged {
    pub seq: u64,
    pub kind: String,
    pub workspace_id: Option<u64>,
    surface_id: Option<u64>,
    pub line: String,
    pub layouts: Layouts,
    records_of: Option<String>,
}

fn session_told_about_records(event: &PublishedEvent) -> Option<String> {
    matches!(
        event.kind.as_str(),
        "terminal.program_record_changed"
            | "terminal.program_record_removed"
            | "terminal.program_resume_changed"
            | "terminal.clipboard_written"
            | "terminal.progress_report"
    )
    .then(|| event.ids.session.clone())
    .flatten()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TypePattern {
    Exact(String),
    Family(String),
}

impl TypePattern {
    fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if let Some(family) = raw.strip_suffix(".*") {
            if family.is_empty() || family.contains('*') {
                return Err(format!(
                    "'{raw}' is not an event type or a family such as terminal.*"
                ));
            }
            return Ok(Self::Family(format!("{family}.")));
        }
        if raw.is_empty() || raw.contains('*') {
            return Err(format!(
                "'{raw}' is not an event type or a family such as terminal.*"
            ));
        }
        Ok(Self::Exact(raw.to_string()))
    }

    fn matches(&self, kind: &str) -> bool {
        match self {
            Self::Exact(name) => name == kind,
            Self::Family(prefix) => kind.starts_with(prefix.as_str()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    types: Vec<TypePattern>,
    workspace_id: Option<u64>,
    surface_id: Option<u64>,
}

impl Filter {
    pub fn new(types: Option<&[String]>, workspace_id: Option<u64>) -> Result<Self, String> {
        let types = types
            .unwrap_or_default()
            .iter()
            .flat_map(|entry| entry.split(','))
            .filter(|entry| !entry.trim().is_empty())
            .map(TypePattern::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            types,
            workspace_id,
            surface_id: None,
        })
    }

    pub(crate) fn for_surface(kinds: &[&str], surface_id: u64) -> Self {
        Self {
            types: kinds
                .iter()
                .map(|kind| TypePattern::Exact((*kind).into()))
                .collect(),
            surface_id: Some(surface_id),
            ..Self::default()
        }
    }

    pub fn matches(&self, logged: &Logged) -> bool {
        self.covers(&logged.kind, logged.workspace_id)
            && self
                .surface_id
                .is_none_or(|id| logged.surface_id == Some(id))
    }

    fn covers(&self, kind: &str, workspace_id: Option<u64>) -> bool {
        let kind_matches =
            self.types.is_empty() || self.types.iter().any(|pattern| pattern.matches(kind));
        let workspace_matches = self
            .workspace_id
            .is_none_or(|workspace| workspace_id == Some(workspace));
        kind_matches && workspace_matches
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evicted {
    pub seq: u64,
    pub epoch: String,
}

pub enum Delivery {
    Event(Arc<Logged>),
    Quiet,
    Overflowed,
    Closed,
}

pub struct Subscription {
    pub id: u64,
    pub seq: u64,
    pub epoch: String,
    pub replay: Vec<Arc<Logged>>,
    live: Receiver<Arc<Logged>>,
    backlog: Arc<AtomicUsize>,
    overflowed: Arc<AtomicBool>,
}

impl Subscription {
    pub fn next(&self, timeout: Duration) -> Delivery {
        if self.overflowed.load(Ordering::Acquire) {
            return Delivery::Overflowed;
        }
        match self.live.recv_timeout(timeout) {
            Ok(_) if self.overflowed.load(Ordering::Acquire) => Delivery::Overflowed,
            Ok(logged) => {
                self.backlog.fetch_sub(logged.line.len(), Ordering::AcqRel);
                Delivery::Event(logged)
            }
            Err(RecvTimeoutError::Timeout) => Delivery::Quiet,
            Err(RecvTimeoutError::Disconnected) if self.overflowed.load(Ordering::Acquire) => {
                Delivery::Overflowed
            }
            Err(RecvTimeoutError::Disconnected) => Delivery::Closed,
        }
    }
}

struct Follower {
    id: u64,
    filter: Filter,
    tx: Sender<Arc<Logged>>,
    backlog: Arc<AtomicUsize>,
    overflowed: Arc<AtomicBool>,
}

#[derive(Default)]
struct Inner {
    last_seq: u64,
    ring: VecDeque<Arc<Logged>>,
    evicted_through: u64,
    lost_records: HashMap<(String, Option<u64>), u64>,
    record_events: HashMap<String, usize>,
    followers: Vec<Follower>,
    surface_actions: Vec<SurfaceAction>,
    surface_renames: HashMap<u64, Weak<SurfaceRenames>>,
    next_follower: u64,
    closed: bool,
    layouts: SharedLayouts,
}

struct SurfaceAction {
    id: u64,
    surface: u64,
    lifetime: Weak<ActionLifetime>,
}

pub(crate) struct SurfaceRenames {
    surface: u64,
    pending: Mutex<VecDeque<u64>>,
}

impl SurfaceRenames {
    fn pending(&self) -> std::sync::MutexGuard<'_, VecDeque<u64>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, seq: u64) {
        let mut pending = self.pending();
        if pending.len() == CONTROL_PENDING_EVENTS {
            pending.pop_back();
        }
        pending.push_back(seq);
    }

    pub(crate) fn deliver(&self, mut send: impl FnMut(u64, u64) -> bool) {
        let mut pending = self.pending();
        while let Some(&seq) = pending.front() {
            if !send(self.surface, seq) {
                return;
            }
            pending.pop_front();
        }
    }
}

pub struct EventLog {
    epoch: String,
    inner: Mutex<Inner>,
}

pub fn fresh_epoch(pid: u32, started_at_ms: u64) -> String {
    static STARTS: AtomicU64 = AtomicU64::new(0);
    let start = STARTS.fetch_add(1, Ordering::Relaxed);
    format!("{pid:x}-{started_at_ms:x}-{start:x}")
}

impl EventLog {
    pub fn new(epoch: impl Into<String>, layouts: SharedLayouts) -> Self {
        Self {
            epoch: epoch.into(),
            inner: Mutex::new(Inner {
                layouts,
                ..Inner::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn last_seq(&self) -> u64 {
        self.lock().last_seq
    }

    pub fn ring_len(&self) -> usize {
        self.lock().ring.len()
    }

    pub fn follower_count(&self) -> usize {
        self.lock().followers.len()
    }

    pub fn append(&self, ids: EventIds, data: &EventData) -> u64 {
        let event = PublishedEvent::new(ids, data);
        assert_declared(&event);
        append_locked(&mut self.lock(), event)
    }

    pub fn append_all(&self, events: impl IntoIterator<Item = PublishedEvent>) -> Vec<u64> {
        let events: Vec<PublishedEvent> = events.into_iter().collect();
        events.iter().for_each(assert_declared);
        let mut inner = self.lock();
        events
            .into_iter()
            .map(|event| append_locked(&mut inner, event))
            .collect()
    }

    pub fn follow(
        &self,
        since: Option<u64>,
        epoch: Option<&str>,
        filter: Filter,
    ) -> Result<Subscription, Evicted> {
        let mut inner = self.lock();
        let evicted = || Evicted {
            seq: inner.last_seq,
            epoch: self.epoch.clone(),
        };
        if epoch.is_some_and(|epoch| epoch != self.epoch) {
            return Err(evicted());
        }
        let replay = match since {
            None => Vec::new(),
            Some(since) => {
                let lost = inner.lost_records.iter().any(|((kind, workspace), seq)| {
                    *seq > since && filter.covers(kind, *workspace)
                });
                if since > inner.last_seq || since < inner.evicted_through || lost {
                    return Err(evicted());
                }
                inner
                    .ring
                    .iter()
                    .filter(|logged| logged.seq > since && filter.matches(logged))
                    .cloned()
                    .collect()
            }
        };
        let (tx, live) = channel();
        let backlog = Arc::new(AtomicUsize::new(0));
        let overflowed = Arc::new(AtomicBool::new(false));
        inner.next_follower += 1;
        let id = inner.next_follower;
        if !inner.closed {
            inner.followers.push(Follower {
                id,
                filter,
                tx,
                backlog: Arc::clone(&backlog),
                overflowed: Arc::clone(&overflowed),
            });
        }
        Ok(Subscription {
            id,
            seq: inner.last_seq,
            epoch: self.epoch.clone(),
            replay,
            live,
            backlog,
            overflowed,
        })
    }

    pub fn unfollow(&self, id: u64) {
        self.lock().followers.retain(|follower| follower.id != id);
    }

    pub(crate) fn watch_surface_action(&self, surface: u64, lifetime: &Arc<ActionLifetime>) -> u64 {
        let mut inner = self.lock();
        let id = inner.next_follower;
        inner.next_follower += 1;
        if inner.closed {
            lifetime.cancel();
        } else {
            inner.surface_actions.push(SurfaceAction {
                id,
                surface,
                lifetime: Arc::downgrade(lifetime),
            });
        }
        id
    }

    pub(crate) fn unwatch_surface_action(&self, id: u64) {
        self.lock().surface_actions.retain(|watch| watch.id != id);
    }

    pub(crate) fn watch_surface_renames(&self, surface: u64) -> Option<Arc<SurfaceRenames>> {
        let mut inner = self.lock();
        if inner.closed {
            return None;
        }
        inner
            .surface_renames
            .retain(|_, watch| watch.strong_count() > 0);
        let watch = Arc::new(SurfaceRenames {
            surface,
            pending: Mutex::default(),
        });
        inner
            .surface_renames
            .insert(surface, Arc::downgrade(&watch));
        Some(watch)
    }

    pub fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.followers.clear();
        for watch in inner
            .surface_renames
            .drain()
            .filter_map(|(_, watch)| watch.upgrade())
        {
            watch.pending().clear();
        }
        for watch in inner.surface_actions.drain(..) {
            if let Some(lifetime) = watch.lifetime.upgrade() {
                lifetime.cancel();
            }
        }
    }
}

fn assert_declared(event: &PublishedEvent) {
    debug_assert_eq!(
        check_event(
            EVENTS_FOLLOW,
            &serde_json::json!(Event {
                seq: 0,
                ts: 0,
                kind: event.kind.clone(),
                ids: event.ids.clone(),
                data: event.data.clone(),
            })
        ),
        Ok(()),
        "the worker logged an event its help does not describe"
    );
}

impl Inner {
    fn make_room(&mut self) {
        if self.ring.len() < RING_CAPACITY {
            return;
        }
        let crowding = (self.record_events.values().sum::<usize>() > RECORD_EVENTS_KEPT_WHEN_FULL)
            .then(|| self.record_events.iter().max_by_key(|(_, count)| **count))
            .flatten()
            .map(|(session, _)| session.clone());
        let dropped = match crowding {
            Some(session) => self.drop_the_oldest_record_event_of(&session),
            None => {
                let dropped = self.ring.pop_front();
                if let Some(logged) = &dropped {
                    self.evicted_through = logged.seq;
                }
                dropped
            }
        };
        if let Some(session) = dropped
            .as_ref()
            .and_then(|logged| logged.records_of.as_ref())
            && let Some(count) = self.record_events.get_mut(session)
        {
            *count -= 1;
            if *count == 0 {
                self.record_events.remove(session);
            }
        }
    }

    fn drop_the_oldest_record_event_of(&mut self, session: &str) -> Option<Arc<Logged>> {
        let oldest = self
            .ring
            .iter()
            .position(|logged| logged.records_of.as_deref() == Some(session))?;
        let dropped = self.ring.remove(oldest)?;
        let lost = self
            .lost_records
            .entry((dropped.kind.clone(), dropped.workspace_id))
            .or_default();
        *lost = dropped.seq.max(*lost);
        Some(dropped)
    }
}

fn append_locked(inner: &mut Inner, published: PublishedEvent) -> u64 {
    let records_of = session_told_about_records(&published);
    let PublishedEvent { kind, ids, data } = published;
    if kind == "surface.closed"
        && let Some(surface) = ids.surface_id
    {
        inner.surface_actions.retain(|watch| {
            if watch.surface != surface {
                return true;
            }
            if let Some(lifetime) = watch.lifetime.upgrade() {
                lifetime.cancel();
            }
            false
        });
    }
    inner.last_seq += 1;
    let seq = inner.last_seq;
    if matches!(kind.as_str(), "surface.renamed" | "surface.closed")
        && let Some(watch) = ids
            .surface_id
            .and_then(|id| inner.surface_renames.get(&id))
            .and_then(Weak::upgrade)
    {
        if kind == "surface.closed" {
            watch.pending().clear();
        } else {
            watch.publish(seq);
        }
    }
    let workspace_id = ids.workspace_id;
    let mut event = Event {
        seq,
        ts: crate::state::now_ms(),
        kind: kind.clone(),
        ids,
        data,
    };
    let line = serde_json::to_string(&event).unwrap_or_else(|error| {
        log::warn!("paneflow-serve: an event of type {kind} did not serialize: {error}");
        format!(
            "{{\"seq\":{seq},\"ts\":{},\"type\":\"{kind}\",\"data\":{{}}}}",
            event.ts
        )
    });
    let line_without_its_copy = (event.kind == "terminal.clipboard_written"
        && event.data.remove("text").is_some())
    .then(|| serde_json::to_string(&event).ok())
    .flatten();
    let logged = Arc::new(Logged {
        seq,
        kind,
        workspace_id,
        surface_id: event.ids.surface_id,
        line,
        layouts: inner.layouts.current(),
        records_of,
    });
    inner.make_room();
    if let Some(session) = &logged.records_of {
        *inner.record_events.entry(session.clone()).or_default() += 1;
    }
    inner.ring.push_back(match line_without_its_copy {
        Some(line) => Arc::new(Logged {
            line,
            ..Logged::clone(&logged)
        }),
        None => Arc::clone(&logged),
    });
    let size = logged.line.len();
    inner.followers.retain(|follower| {
        if !follower.filter.matches(&logged) {
            return true;
        }
        let held = follower.backlog.load(Ordering::Acquire);
        if held.saturating_add(size) > MAX_FOLLOWER_BACKLOG_BYTES {
            follower.overflowed.store(true, Ordering::Release);
            return false;
        }
        follower.backlog.fetch_add(size, Ordering::AcqRel);
        follower.tx.send(Arc::clone(&logged)).is_ok()
    });
    seq
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::methods::events::{ChangedRevision, NoData, TerminalBellRung, TerminalTitle};
    use paneflow_api::methods::program_records::{ProgramRecordRemoved, RecordRemovalReason};
    use serde_json::{Value, json};

    fn session(id: &str) -> EventIds {
        EventIds {
            session: Some(id.to_string()),
            ..EventIds::default()
        }
    }

    fn bell() -> EventData {
        EventData::TerminalBell(TerminalBellRung { bell_at_ms: 1 })
    }

    fn pane(workspace: u64) -> EventIds {
        EventIds {
            workspace_id: Some(workspace),
            tab_id: Some(2),
            pane_id: Some(3),
            ..EventIds::default()
        }
    }

    fn drain(subscription: &Subscription) -> Vec<u64> {
        let mut seqs = Vec::new();
        while let Delivery::Event(logged) = subscription.next(Duration::ZERO) {
            seqs.push(logged.seq);
        }
        seqs
    }

    #[test]
    fn an_appended_event_carries_the_next_seq_a_ts_its_type_ids_and_data() {
        let log = EventLog::new("e", SharedLayouts::default());
        assert_eq!(log.append(session("s"), &bell()), 1);
        let seq = log.append(
            EventIds {
                workspace_id: Some(1),
                tab_id: Some(2),
                ..EventIds::default()
            },
            &EventData::LayoutChanged(ChangedRevision { revision: 9 }),
        );
        assert_eq!(seq, 2);
        let subscription = log.follow(Some(1), Some("e"), Filter::default()).unwrap();
        let event: Value = serde_json::from_str(&subscription.replay[0].line).unwrap();
        assert_eq!(event["seq"], 2);
        assert!(event["ts"].as_u64().is_some_and(|ts| ts > 0));
        assert_eq!(event["type"], "layout.changed");
        assert_eq!(event["workspace_id"], 1);
        assert_eq!(event["tab_id"], 2);
        assert!(event.get("pane_id").is_none());
        assert_eq!(event["data"], json!({"revision": 9}));
    }

    #[test]
    fn a_copy_is_told_live_with_its_text_and_replayed_without_it() {
        use paneflow_api::methods::announcements::ClipboardWritten;
        let log = EventLog::new("e", SharedLayouts::default());
        let live = log.follow(None, None, Filter::default()).unwrap();
        let written = ClipboardWritten::of(3, "secret");
        log.append(session("s"), &EventData::TerminalClipboardWritten(written));
        let Delivery::Event(told) = live.next(Duration::ZERO) else {
            panic!("the follower hears the copy");
        };
        let replayed = log.follow(Some(0), Some("e"), Filter::default()).unwrap();
        let data = |line: &str| serde_json::from_str::<Value>(line).unwrap()["data"].clone();
        assert_eq!(
            data(&told.line),
            json!({"id": 3, "text": "secret", "bytes": 6})
        );
        assert_eq!(data(&replayed.replay[0].line), json!({"id": 3, "bytes": 6}));
    }

    #[test]
    fn a_follower_with_since_replays_exactly_the_missed_events_then_receives_live_ones() {
        let log = EventLog::new("e", SharedLayouts::default());
        for _ in 0..5 {
            log.append(session("s"), &bell());
        }
        let subscription = log.follow(Some(2), Some("e"), Filter::default()).unwrap();
        assert_eq!(subscription.seq, 5);
        let replayed: Vec<u64> = subscription
            .replay
            .iter()
            .map(|logged| logged.seq)
            .collect();
        assert_eq!(replayed, vec![3, 4, 5]);
        log.append(session("s"), &bell());
        assert_eq!(drain(&subscription), vec![6]);
    }

    #[test]
    fn a_since_older_than_the_ring_or_another_epoch_is_evicted_with_the_current_position() {
        let log = EventLog::new("e", SharedLayouts::default());
        for _ in 0..(RING_CAPACITY + 10) {
            log.append(session("s"), &bell());
        }
        assert_eq!(log.ring_len(), RING_CAPACITY);
        assert_eq!(log.last_seq(), (RING_CAPACITY + 10) as u64);
        let expected = Evicted {
            seq: (RING_CAPACITY + 10) as u64,
            epoch: "e".to_string(),
        };
        assert_eq!(
            log.follow(Some(5), Some("e"), Filter::default()).err(),
            Some(expected.clone())
        );
        assert_eq!(
            log.follow(Some(20), Some("other"), Filter::default()).err(),
            Some(expected.clone())
        );
        assert_eq!(
            log.follow(Some(10_000), None, Filter::default()).err(),
            Some(expected.clone())
        );
        assert_eq!(
            log.follow(None, Some("other"), Filter::default()).err(),
            Some(expected),
            "an epoch from another worker start is refused even with no since"
        );
        let oldest_kept = log
            .follow(Some(10), Some("e"), Filter::default())
            .expect("the events after seq 10 are all still in the ring");
        assert_eq!(oldest_kept.replay.len(), RING_CAPACITY);
        assert_eq!(oldest_kept.replay[0].seq, 11);
    }

    fn record_event(id: &str) -> EventData {
        EventData::TerminalProgramRecordRemoved(ProgramRecordRemoved {
            ids: vec![id.to_string()],
            reason: RecordRemovalReason::Clear,
        })
    }

    fn reported(id: &str, state: &str) -> EventData {
        EventData::TerminalProgramRecordChanged(Box::new(
            serde_json::from_value(json!({
                "id": id,
                "reason": "report",
                "record": {"id": id, "state": state, "updated_at_ms": 1, "generation": 1},
            }))
            .unwrap(),
        ))
    }

    fn typed(kind: &str) -> Filter {
        Filter::new(Some(&[kind.to_string()]), None).unwrap()
    }

    #[test]
    fn a_dropped_event_is_a_loss_even_when_a_later_one_replaced_what_it_said() {
        let log = EventLog::new("e", SharedLayouts::default());
        let removed = log.append(session("noisy"), &record_event("build"));
        log.append(session("noisy"), &reported("build", "done"));
        for _ in 0..RING_CAPACITY * 2 {
            log.append(session("noisy"), &reported("build", "working"));
        }
        for filter in [
            Filter::default(),
            typed("terminal.*"),
            typed("terminal.program_record_removed"),
        ] {
            assert!(
                log.follow(Some(0), Some("e"), filter.clone()).is_err(),
                "{filter:?} would miss events without a word"
            );
        }
        assert!(
            log.follow(
                Some(removed),
                Some("e"),
                typed("terminal.program_record_removed")
            )
            .is_ok(),
            "that follower already had the one removal"
        );
        let oldest = log.lock().ring[0].seq;
        let resumed = log
            .follow(Some(oldest - 1), Some("e"), Filter::default())
            .unwrap();
        let seqs: Vec<u64> = resumed.replay.iter().map(|logged| logged.seq).collect();
        assert_eq!(seqs, (oldest..=log.last_seq()).collect::<Vec<_>>());
    }

    #[test]
    fn a_pane_that_floods_the_log_only_drops_its_own_status_events() {
        let log = EventLog::new("e", SharedLayouts::default());
        log.append(session("quiet"), &record_event("mine"));
        log.append(pane(7), &EventData::PaneCreated(NoData {}));
        log.append(session("quiet"), &bell());
        for turn in 0..RING_CAPACITY * 4 {
            log.append(session("noisy"), &record_event(&format!("job{}", turn % 5)));
        }
        assert_eq!(log.ring_len(), RING_CAPACITY);
        let kept: Vec<u64> = log.lock().ring.iter().map(|logged| logged.seq).collect();
        assert_eq!(kept[..3], [1, 2, 3]);
        for unharmed in ["pane.*", "terminal.bell"] {
            let resumed = log.follow(Some(0), Some("e"), typed(unharmed)).unwrap();
            assert_eq!(resumed.replay.len(), 1, "{unharmed}");
        }
    }

    #[test]
    fn records_lost_for_good_evict_only_the_followers_that_asked_for_them() {
        let log = EventLog::new("e", SharedLayouts::default());
        log.append(pane(7), &EventData::PaneCreated(NoData {}));
        for turn in 0..RING_CAPACITY * 2 {
            log.append(session("noisy"), &record_event(&format!("job{turn}")));
        }
        let records = Filter::new(Some(&["terminal.*".to_string()]), None).unwrap();
        assert!(log.follow(Some(0), Some("e"), records.clone()).is_err());
        assert!(
            log.follow(Some(log.last_seq() - 1), Some("e"), records)
                .is_ok()
        );
        let panes = Filter::new(Some(&["pane.*".to_string()]), None).unwrap();
        assert_eq!(
            log.follow(Some(0), Some("e"), panes).unwrap().replay.len(),
            1
        );
        let elsewhere = Filter::new(None, Some(7)).unwrap();
        assert_eq!(
            log.follow(Some(0), Some("e"), elsewhere)
                .unwrap()
                .replay
                .len(),
            1
        );
    }

    #[test]
    fn a_type_and_workspace_filter_sends_only_matching_events_with_their_log_seq() {
        let log = EventLog::new("e", SharedLayouts::default());
        let filter = Filter::new(
            Some(&["terminal.*".to_string(), "pane.closed".to_string()]),
            None,
        )
        .unwrap();
        let typed = log.follow(None, None, filter).unwrap();
        let in_workspace = log
            .follow(None, None, Filter::new(None, Some(7)).unwrap())
            .unwrap();
        log.append(session("s"), &bell());
        log.append(pane(7), &EventData::PaneCreated(NoData {}));
        log.append(pane(8), &EventData::PaneClosed(NoData {}));
        assert_eq!(drain(&typed), vec![1, 3]);
        assert_eq!(drain(&in_workspace), vec![2]);
        assert!(Filter::new(Some(&["*".to_string()]), None).is_err());
        assert!(Filter::new(Some(&["terminal.*,pane.closed".to_string()]), None).is_ok());
    }

    #[test]
    fn own_rename_notices_filter_at_publication_and_discard_a_closed_generation() {
        use paneflow_api::methods::events::{ChangedAvailability, CloseReason, ClosedSurface};

        let log = EventLog::new("e", SharedLayouts::default());
        let own = EventIds {
            surface_id: Some(4),
            ..pane(7)
        };
        let other = EventIds {
            surface_id: Some(5),
            ..own.clone()
        };
        let notified = log.watch_surface_renames(4).unwrap();
        let renamed = EventData::SurfaceRenamed(NoData {});
        log.append(other, &renamed);
        log.append(
            own.clone(),
            &EventData::SurfaceAvailabilityChanged(ChangedAvailability { availability: None }),
        );
        let mut delivered = Vec::new();
        notified.deliver(|surface, seq| {
            delivered.push((surface, seq));
            true
        });
        assert!(delivered.is_empty());
        log.append(own.clone(), &renamed);
        notified.deliver(|_, _| false);
        log.append(
            own.clone(),
            &EventData::SurfaceClosed(ClosedSurface {
                type_name: "test".into(),
                variant: "test.plain".into(),
                label: "Plain".into(),
                layer_id: None,
                reason: CloseReason::Request,
                host: None,
            }),
        );
        notified.deliver(|surface, seq| {
            delivered.push((surface, seq));
            true
        });
        assert!(delivered.is_empty());

        let first = log.append(own.clone(), &renamed);
        let mut last = first;
        for _ in 0..CONTROL_PENDING_EVENTS {
            last = log.append(own.clone(), &renamed);
        }
        notified.deliver(|surface, seq| {
            delivered.push((surface, seq));
            true
        });
        assert_eq!(delivered.len(), CONTROL_PENDING_EVENTS);
        assert_eq!(delivered.first(), Some(&(4, first)));
        assert_eq!(delivered.last(), Some(&(4, last)));
        assert!(delivered.windows(2).all(|pair| pair[0].1 < pair[1].1));
        log.append(own, &renamed);
        log.close();
        notified.deliver(|_, _| panic!("shutdown clears pending renames"));
    }

    #[test]
    fn a_surface_follower_filters_at_the_log_and_can_be_closed() {
        let log = EventLog::new("e", SharedLayouts::default());
        let own = EventIds {
            surface_id: Some(4),
            ..pane(7)
        };
        let other = EventIds {
            surface_id: Some(5),
            ..own.clone()
        };
        let renamed = EventData::SurfaceRenamed(NoData {});
        log.append(own.clone(), &renamed);
        let subscription = log
            .follow(None, None, Filter::for_surface(&["surface.renamed"], 4))
            .unwrap();
        assert!(subscription.replay.is_empty());
        log.append(other, &renamed);
        let matched = log.append(own.clone(), &renamed);
        assert_eq!(drain(&subscription), vec![matched]);
        log.unfollow(subscription.id);
        log.append(own, &renamed);
        assert!(matches!(
            subscription.next(Duration::ZERO),
            Delivery::Closed
        ));
    }

    #[test]
    fn a_follower_more_than_eight_mebibytes_behind_is_dropped_and_others_keep_receiving() {
        let log = EventLog::new("e", SharedLayouts::default());
        let stalled = log.follow(None, None, Filter::default()).unwrap();
        let reading = log.follow(None, None, Filter::default()).unwrap();
        let payload = "x".repeat(32 * 1024);
        let mut received = 0usize;
        let total = MAX_FOLLOWER_BACKLOG_BYTES / payload.len() + 8;
        for _ in 0..total {
            log.append(
                session("s"),
                &EventData::TerminalTitleChanged(TerminalTitle {
                    title: payload.clone(),
                    owner: None,
                }),
            );
            received += drain(&reading).len();
        }
        assert_eq!(received, total);
        assert_eq!(log.follower_count(), 1);
        assert!(matches!(
            stalled.next(Duration::from_millis(1)),
            Delivery::Overflowed
        ));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "the worker logged an event its help does not describe")]
    fn an_event_without_the_id_its_schema_requires_is_refused() {
        let log = EventLog::new("e", SharedLayouts::default());
        log.append(EventIds::default(), &bell());
    }

    #[test]
    fn a_closed_log_ends_every_stream() {
        let log = EventLog::new("e", SharedLayouts::default());
        let subscription = log.follow(None, None, Filter::default()).unwrap();
        log.close();
        assert!(matches!(
            subscription.next(Duration::from_millis(1)),
            Delivery::Closed
        ));
    }
}
