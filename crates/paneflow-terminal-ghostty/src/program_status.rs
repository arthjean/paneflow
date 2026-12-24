use crate::{ProgramStatusReport, ProgramStatusState};

pub const MAX_PROGRAM_STATUS_RECORDS: usize = 256;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_ID_SEGMENT_BYTES: usize = 32;
pub const MAX_ID_LEVELS: usize = 8;
pub const MAX_APP_BYTES: usize = 32;
pub const MAX_TITLE_BYTES: usize = 192;
pub const MAX_MESSAGE_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Departure {
    IdTooLong,
    IdSegmentTooLong,
    IdTooDeep,
    IdGrammar,
    AppTooLong,
    AppCharacter,
    TitleTooLong,
    MessageTooLong,
    ControlCharacter,
}

pub fn departure_from_r1(report: &ProgramStatusReport) -> Option<Departure> {
    if let Some(departure) = id_departure(&report.id) {
        return Some(departure);
    }
    if report.app.len() > MAX_APP_BYTES {
        return Some(Departure::AppTooLong);
    }
    if !report.app.bytes().all(is_name_byte) {
        return Some(Departure::AppCharacter);
    }
    if report.title.len() > MAX_TITLE_BYTES {
        return Some(Departure::TitleTooLong);
    }
    if report.message.len() > MAX_MESSAGE_BYTES {
        return Some(Departure::MessageTooLong);
    }
    if report
        .title
        .chars()
        .chain(report.message.chars())
        .any(char::is_control)
    {
        return Some(Departure::ControlCharacter);
    }
    None
}

fn id_departure(id: &str) -> Option<Departure> {
    if id.is_empty() {
        return None;
    }
    if id.len() > MAX_ID_BYTES {
        return Some(Departure::IdTooLong);
    }
    let segments: Vec<&str> = id.split('/').collect();
    if segments.len() > MAX_ID_LEVELS {
        return Some(Departure::IdTooDeep);
    }
    for segment in segments {
        if segment.len() > MAX_ID_SEGMENT_BYTES {
            return Some(Departure::IdSegmentTooLong);
        }
        if segment.is_empty() || !segment.bytes().all(is_name_byte) {
            return Some(Departure::IdGrammar);
        }
    }
    None
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'+' | b'-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Unstamped,
    Stamped(Option<u32>),
}

#[derive(Debug, Clone)]
pub struct ProgramStatusRecord {
    report: ProgramStatusReport,
    updated: u64,
    updated_at_ms: u64,
    generation: u64,
    owner: Owner,
}

impl ProgramStatusRecord {
    pub fn report(&self) -> &ProgramStatusReport {
        &self.report
    }

    pub fn updated_at_ms(&self) -> u64 {
        self.updated_at_ms
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn owner_pid(&self) -> Option<u32> {
        match self.owner {
            Owner::Stamped(owner) => owner,
            Owner::Unstamped => None,
        }
    }

    fn is_in_progress(&self) -> bool {
        matches!(
            self.report.state,
            ProgramStatusState::Working | ProgramStatusState::Blocked
        )
    }
}

pub fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalCause {
    Clear,
    ChildExited,
    Reset,
    Prompt,
    Foreground,
    Evicted,
}

#[derive(Debug, Clone)]
pub enum RecordChange {
    Reported {
        record: Box<ProgramStatusRecord>,
        effective_app: String,
    },
    Removed {
        ids: Vec<String>,
        cause: RemovalCause,
    },
}

#[derive(Debug, Default)]
pub struct ProgramStatusRecords {
    records: Vec<ProgramStatusRecord>,
    clock: u64,
    last_updated_at_ms: u64,
    last_generation: u64,
    turns: u64,
    finished: u64,
    errors: u64,
    capable: bool,
    reported: bool,
    dropped_departures: u64,
    changes: Option<Vec<RecordChange>>,
    emptied_by_the_last_report: bool,
}

impl ProgramStatusRecords {
    pub fn track_changes(&mut self) {
        self.changes.get_or_insert_default();
    }

    pub fn take_changes(&mut self) -> Vec<RecordChange> {
        self.changes
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    fn remove_where(
        &mut self,
        cause: RemovalCause,
        removed: impl Fn(&ProgramStatusRecord) -> bool,
    ) {
        self.emptied_by_the_last_report = false;
        let mut ids = Vec::new();
        self.records.retain(|record| {
            let removed = removed(record);
            if removed && self.changes.is_some() {
                ids.push(record.report.id.clone());
            }
            !removed
        });
        if let Some(changes) = self.changes.as_mut()
            && !ids.is_empty()
        {
            ids.sort_unstable();
            changes.push(RecordChange::Removed { ids, cause });
        }
    }

    pub fn drop_departure(&mut self) {
        self.dropped_departures = self.dropped_departures.wrapping_add(1);
    }

    pub fn dropped_departures(&self) -> u64 {
        self.dropped_departures
    }

    pub fn apply(&mut self, report: ProgramStatusReport) {
        self.apply_at(report, unix_now_ms());
    }

    pub fn apply_at(&mut self, report: ProgramStatusReport, now_ms: u64) {
        self.reported = true;
        self.capable = true;
        self.emptied_by_the_last_report = false;
        match report.state {
            ProgramStatusState::Done => self.finished = self.finished.wrapping_add(1),
            ProgramStatusState::Error => self.errors = self.errors.wrapping_add(1),
            _ => {}
        }
        let was_working = self.is_working();
        self.record(report, now_ms);
        if !was_working && self.is_working() {
            self.turns = self.turns.wrapping_add(1);
        }
    }

    pub fn turns(&self) -> u64 {
        self.turns
    }

    pub fn finished(&self) -> u64 {
        self.finished
    }

    pub fn errors(&self) -> u64 {
        self.errors
    }

    pub fn is_capable(&self) -> bool {
        self.capable
    }

    pub fn mark_capable(&mut self) {
        self.capable = true;
    }

    pub fn has_reported(&self) -> bool {
        self.reported
    }

    fn is_working(&self) -> bool {
        self.current()
            .is_some_and(|report| report.state == ProgramStatusState::Working)
    }

    fn record(&mut self, report: ProgramStatusReport, now_ms: u64) {
        if report.state == ProgramStatusState::Clear {
            self.clear_subtree(&report.id);
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        self.last_updated_at_ms = self.last_updated_at_ms.max(now_ms);
        let generation = match self
            .records
            .iter()
            .find(|record| record.report.id == report.id)
        {
            Some(record) => record.generation,
            None => self.next_generation(),
        };
        let stamped = ProgramStatusRecord {
            report,
            updated: self.clock,
            updated_at_ms: self.last_updated_at_ms,
            generation,
            owner: Owner::Unstamped,
        };
        let id = stamped.report.id.clone();
        if let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.report.id == id)
        {
            *record = stamped;
        } else {
            if self.records.len() >= MAX_PROGRAM_STATUS_RECORDS
                && let Some(stalest) = self.records.iter().map(|record| record.updated).min()
            {
                self.remove_where(RemovalCause::Evicted, |record| record.updated == stalest);
            }
            self.records.push(stamped);
        }
        self.note_report(&id);
    }

    fn next_generation(&mut self) -> u64 {
        self.last_generation = if self.last_generation == 0 {
            self.last_updated_at_ms.saturating_mul(1000)
        } else {
            self.last_generation.saturating_add(1)
        };
        self.last_generation
    }

    fn note_report(&mut self, id: &str) {
        if self.changes.is_none() {
            return;
        }
        let Some(record) = self.records.iter().find(|record| record.report.id == id) else {
            return;
        };
        let effective_app = self.effective_app(record);
        let record = Box::new(record.clone());
        if let Some(changes) = self.changes.as_mut() {
            changes.push(RecordChange::Reported {
                record,
                effective_app,
            });
        }
    }

    pub fn prompt_started(&mut self) {
        self.remove_where(RemovalCause::Prompt, ProgramStatusRecord::is_in_progress);
        self.capable = false;
    }

    pub fn child_exited(&mut self) {
        self.remove_where(
            RemovalCause::ChildExited,
            ProgramStatusRecord::is_in_progress,
        );
    }

    pub fn release_in_progress_not_owned_by(&mut self, in_front: impl Fn(u32) -> bool) {
        self.remove_where(RemovalCause::Foreground, |record| {
            record.is_in_progress() && !record.owner_pid().is_some_and(&in_front)
        });
    }

    pub fn has_unstamped_owner(&self) -> bool {
        self.records
            .iter()
            .any(|record| record.owner == Owner::Unstamped)
    }

    pub fn stamp_owner(&mut self, owner_pid: Option<u32>) {
        for record in &mut self.records {
            if record.owner == Owner::Unstamped {
                record.owner = Owner::Stamped(owner_pid);
            }
        }
        for change in self.changes.iter_mut().flatten() {
            if let RecordChange::Reported { record, .. } = change
                && record.owner == Owner::Unstamped
            {
                record.owner = Owner::Stamped(owner_pid);
            }
        }
    }

    pub fn records(&self) -> impl Iterator<Item = &ProgramStatusRecord> {
        self.records.iter()
    }

    pub fn clear(&mut self) {
        let held_some = !self.records.is_empty();
        self.remove_where(RemovalCause::Clear, |_| true);
        self.emptied_by_the_last_report = held_some;
    }

    pub fn full_reset(&mut self) {
        if self.emptied_by_the_last_report
            && let Some(RecordChange::Removed { cause, .. }) =
                self.changes.as_mut().and_then(|changes| changes.last_mut())
        {
            *cause = RemovalCause::Reset;
        }
        self.remove_where(RemovalCause::Reset, |_| true);
        self.reported = false;
    }

    pub fn current(&self) -> Option<&ProgramStatusReport> {
        self.records
            .iter()
            .find(|record| record.report.id.is_empty())
            .or_else(|| self.records.iter().max_by_key(|record| record.updated))
            .map(|record| &record.report)
    }

    pub fn published(&self) -> Option<ProgramStatusReport> {
        let current = self.current()?;
        let shown = if current.state == ProgramStatusState::Blocked {
            current
        } else {
            self.records
                .iter()
                .filter(|record| record.report.state == ProgramStatusState::Blocked)
                .max_by_key(|record| record.updated)
                .map_or(current, |record| &record.report)
        };
        let mut report = shown.clone();
        if report.app.is_empty() {
            report.app = self.inherited_app(&report.id).unwrap_or_default();
        }
        Some(report)
    }

    pub fn effective_app(&self, record: &ProgramStatusRecord) -> String {
        if record.report.app.is_empty() {
            self.inherited_app(&record.report.id).unwrap_or_default()
        } else {
            record.report.app.clone()
        }
    }

    fn inherited_app(&self, id: &str) -> Option<String> {
        let mut ancestor = id;
        while !ancestor.is_empty() {
            ancestor = ancestor.rsplit_once('/').map_or("", |(parent, _)| parent);
            if let Some(record) = self
                .records
                .iter()
                .find(|record| record.report.id == ancestor && !record.report.app.is_empty())
            {
                return Some(record.report.app.clone());
            }
        }
        None
    }

    pub fn reports(&self) -> impl Iterator<Item = &ProgramStatusReport> {
        self.records.iter().map(|record| &record.report)
    }

    pub fn get(&self, id: &str) -> Option<&ProgramStatusReport> {
        self.reports().find(|report| report.id == id)
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    fn clear_subtree(&mut self, id: &str) {
        if id.is_empty() {
            self.clear();
            return;
        }
        self.remove_where(RemovalCause::Clear, |record| {
            is_within(&record.report.id, id)
        });
    }
}

fn is_within(id: &str, subtree: &str) -> bool {
    id.strip_prefix(subtree)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProgramStatusKind;

    fn report(id: &str, state: ProgramStatusState) -> ProgramStatusReport {
        ProgramStatusReport {
            state,
            kind: None,
            progress: None,
            id: id.to_string(),
            app: String::new(),
            title: String::new(),
            message: String::new(),
        }
    }

    #[test]
    fn each_entry_into_working_counts_one_turn_and_a_repeat_does_not() {
        let mut records = ProgramStatusRecords::default();
        assert_eq!(records.turns(), 0);
        records.apply(report("", ProgramStatusState::Working));
        records.apply(report("", ProgramStatusState::Working));
        records.apply(report("", ProgramStatusState::Done));
        assert_eq!(records.turns(), 1);
        records.apply(report("", ProgramStatusState::Working));
        records.apply(report("", ProgramStatusState::Idle));
        assert_eq!(
            records.turns(),
            2,
            "a turn as short as one write still counts"
        );
        records.clear();
        records.apply(report("", ProgramStatusState::Working));
        assert_eq!(records.turns(), 3, "a clear does not rewind the count");
    }

    fn ids(records: &ProgramStatusRecords) -> Vec<&str> {
        let mut ids: Vec<&str> = records
            .records
            .iter()
            .map(|record| record.report.id.as_str())
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn a_report_replaces_its_whole_record() {
        let mut records = ProgramStatusRecords::default();
        let mut first = report("", ProgramStatusState::Blocked);
        first.message = "Apply?".into();
        first.kind = Some(ProgramStatusKind::Permission);
        first.progress = Some(40);
        records.apply(first);
        records.apply(report("", ProgramStatusState::Working));

        assert_eq!(records.len(), 1);
        assert_eq!(
            records.current(),
            Some(&report("", ProgramStatusState::Working))
        );
    }

    #[test]
    fn clearing_an_id_removes_its_subtree_and_nothing_else() {
        let mut records = ProgramStatusRecords::default();
        for id in [
            "build",
            "build/test",
            "build/test/unit",
            "builder",
            "deploy",
        ] {
            records.apply(report(id, ProgramStatusState::Working));
        }

        records.apply(report("build", ProgramStatusState::Clear));

        assert_eq!(ids(&records), ["builder", "deploy"]);
    }

    #[test]
    fn clearing_the_empty_id_removes_every_record() {
        let mut records = ProgramStatusRecords::default();
        for id in ["", "build", "deploy/eu"] {
            records.apply(report(id, ProgramStatusState::Done));
        }

        records.apply(report("", ProgramStatusState::Clear));

        assert!(records.is_empty());
        assert_eq!(records.current(), None);
    }

    fn every_state(records: &mut ProgramStatusRecords) {
        records.apply(report("a", ProgramStatusState::Working));
        records.apply(report("b", ProgramStatusState::Blocked));
        records.apply(report("c", ProgramStatusState::Done));
        records.apply(report("d", ProgramStatusState::Error));
        records.apply(report("e", ProgramStatusState::Idle));
    }

    #[test]
    fn every_change_of_a_record_is_told_in_order_with_its_cause() {
        let mut records = ProgramStatusRecords::default();
        records.apply(report("before", ProgramStatusState::Done));
        assert!(records.take_changes().is_empty());
        records.track_changes();
        let mut parent = report("build", ProgramStatusState::Working);
        parent.app = "make".into();
        records.apply(parent);
        records.apply(report("build/test", ProgramStatusState::Working));
        records.apply(report("build/test", ProgramStatusState::Done));
        records.stamp_owner(Some(7));
        records.apply(report("build", ProgramStatusState::Clear));
        records.apply(report("nothing", ProgramStatusState::Clear));
        records.apply(report("x", ProgramStatusState::Working));
        records.prompt_started();
        records.apply(report("x", ProgramStatusState::Working));
        records.release_in_progress_not_owned_by(|owner| owner == 9);
        records.apply(report("x", ProgramStatusState::Blocked));
        records.child_exited();
        records.full_reset();
        for index in 0..=MAX_PROGRAM_STATUS_RECORDS {
            records.apply(report(&format!("{index:03}"), ProgramStatusState::Done));
        }
        let told: Vec<String> = records
            .take_changes()
            .into_iter()
            .map(|change| match change {
                RecordChange::Reported {
                    record,
                    effective_app,
                } => format!(
                    "{}={:?}:{effective_app}:{:?}",
                    record.report().id,
                    record.report().state,
                    record.owner_pid()
                ),
                RecordChange::Removed { ids, cause } => format!("{cause:?} {}", ids.join(",")),
            })
            .collect();
        assert_eq!(
            told[..12],
            [
                "build=Working:make:Some(7)",
                "build/test=Working:make:Some(7)",
                "build/test=Done:make:Some(7)",
                "Clear build,build/test",
                "x=Working::None",
                "Prompt x",
                "x=Working::None",
                "Foreground x",
                "x=Blocked::None",
                "ChildExited x",
                "Reset before",
                "000=Done::None",
            ]
        );
        assert_eq!(told[told.len() - 2..], ["Evicted 000", "256=Done::None"]);
        assert!(records.take_changes().is_empty());
    }

    #[test]
    fn the_clear_report_a_reset_starts_with_is_told_as_the_reset() {
        let causes = |steps: &[fn(&mut ProgramStatusRecords)]| {
            let mut records = ProgramStatusRecords::default();
            records.track_changes();
            records.apply(report("x", ProgramStatusState::Working));
            for step in steps {
                step(&mut records);
            }
            records
                .take_changes()
                .into_iter()
                .filter_map(|change| match change {
                    RecordChange::Removed { cause, .. } => Some(cause),
                    RecordChange::Reported { .. } => None,
                })
                .collect::<Vec<_>>()
        };
        let clear_all = |records: &mut ProgramStatusRecords| {
            records.apply(report("", ProgramStatusState::Clear));
        };
        assert_eq!(
            causes(&[clear_all, ProgramStatusRecords::full_reset]),
            [RemovalCause::Reset]
        );
        assert_eq!(
            causes(&[clear_all, clear_all, ProgramStatusRecords::full_reset]),
            [RemovalCause::Clear],
            "the program cleared its records before it reset the terminal"
        );
    }

    #[test]
    fn a_finished_program_releases_working_and_blocked_but_keeps_idle_done_and_error() {
        let mut records = ProgramStatusRecords::default();
        every_state(&mut records);

        records.child_exited();

        assert_eq!(ids(&records), ["c", "d", "e"]);
    }

    #[test]
    fn a_prompt_releases_working_and_blocked_but_keeps_idle_done_and_error() {
        let mut records = ProgramStatusRecords::default();
        every_state(&mut records);

        records.prompt_started();

        assert_eq!(ids(&records), ["c", "d", "e"]);
    }

    #[test]
    fn a_foreground_change_releases_only_the_in_progress_records_of_other_owners() {
        let mut records = ProgramStatusRecords::default();
        records.apply(report("mine", ProgramStatusState::Working));
        records.stamp_owner(Some(41));
        records.apply(report("theirs", ProgramStatusState::Blocked));
        records.apply(report("done", ProgramStatusState::Done));
        records.stamp_owner(Some(7));
        records.apply(report("unowned", ProgramStatusState::Working));
        records.stamp_owner(None);

        records.release_in_progress_not_owned_by(|owner| owner == 41);

        assert_eq!(ids(&records), ["done", "mine"]);
    }

    #[test]
    fn an_owner_is_stamped_once_and_a_new_report_waits_for_its_own() {
        let mut records = ProgramStatusRecords::default();
        records.apply(report("a", ProgramStatusState::Working));
        assert!(records.has_unstamped_owner());
        records.stamp_owner(Some(12));
        assert!(!records.has_unstamped_owner());
        records.stamp_owner(Some(99));
        records.apply(report("b", ProgramStatusState::Working));
        records.stamp_owner(None);

        let owners: Vec<(String, Option<u32>)> = records
            .records()
            .map(|record| (record.report().id.clone(), record.owner_pid()))
            .collect();
        assert_eq!(
            owners,
            [("a".to_string(), Some(12)), ("b".to_string(), None)]
        );
    }

    #[test]
    fn updated_at_is_the_wall_clock_and_never_moves_back() {
        let mut records = ProgramStatusRecords::default();
        records.apply_at(report("a", ProgramStatusState::Working), 5_000);
        records.apply_at(report("a", ProgramStatusState::Done), 4_000);
        records.apply_at(report("b", ProgramStatusState::Done), 6_000);

        let stamps: Vec<u64> = records
            .records()
            .map(ProgramStatusRecord::updated_at_ms)
            .collect();
        assert_eq!(stamps, [5_000, 6_000]);
    }

    #[test]
    fn a_live_report_is_stamped_with_the_current_unix_time() {
        let before = unix_now_ms();
        let mut records = ProgramStatusRecords::default();
        records.apply(report("a", ProgramStatusState::Done));
        let after = unix_now_ms();

        let stamp = records
            .records()
            .next()
            .map(ProgramStatusRecord::updated_at_ms);
        assert!(stamp.is_some_and(|stamp| (before..=after).contains(&stamp)));
    }

    #[test]
    fn the_root_record_wins_over_a_more_recent_child() {
        let mut records = ProgramStatusRecords::default();
        records.apply(report("", ProgramStatusState::Blocked));
        records.apply(report("job", ProgramStatusState::Working));

        assert_eq!(
            records.current().map(|current| current.state),
            Some(ProgramStatusState::Blocked)
        );
    }

    #[test]
    fn without_a_root_the_most_recently_updated_record_is_current() {
        let mut records = ProgramStatusRecords::default();
        records.apply(report("eu", ProgramStatusState::Working));
        records.apply(report("us", ProgramStatusState::Done));
        records.apply(report("eu", ProgramStatusState::Blocked));

        assert_eq!(
            records.current().map(|current| current.id.as_str()),
            Some("eu")
        );
    }

    #[test]
    fn the_257th_record_evicts_the_least_recently_updated() {
        let mut records = ProgramStatusRecords::default();
        for index in 0..MAX_PROGRAM_STATUS_RECORDS {
            records.apply(report(&format!("job{index}"), ProgramStatusState::Working));
        }
        records.apply(report("job0", ProgramStatusState::Done));

        records.apply(report("job256", ProgramStatusState::Working));

        assert_eq!(records.len(), MAX_PROGRAM_STATUS_RECORDS);
        let ids = ids(&records);
        assert!(ids.contains(&"job0"));
        assert!(!ids.contains(&"job1"));
        assert!(ids.contains(&"job256"));
    }

    #[test]
    fn ten_thousand_distinct_ids_stay_bounded() {
        let mut records = ProgramStatusRecords::default();
        for index in 0..10_000 {
            records.apply(report(&format!("job{index}"), ProgramStatusState::Working));
        }

        assert_eq!(records.len(), MAX_PROGRAM_STATUS_RECORDS);
        assert!(records.records.capacity() <= MAX_PROGRAM_STATUS_RECORDS * 2);
        assert_eq!(
            records.current().map(|current| current.id.as_str()),
            Some("job9999")
        );
    }

    #[test]
    fn a_child_without_an_app_inherits_the_nearest_ancestor_app() {
        let mut records = ProgramStatusRecords::default();
        records.apply(build_with_app("build", "cargo"));
        records.apply(report("build/test", ProgramStatusState::Blocked));

        let published = records.published().expect("a current record");
        assert_eq!(published.id, "build/test");
        assert_eq!(published.state, ProgramStatusState::Blocked);
        assert_eq!(published.app, "cargo");
    }

    fn build_with_app(id: &str, app: &str) -> ProgramStatusReport {
        let mut build = report(id, ProgramStatusState::Working);
        build.app = app.into();
        build
    }

    #[test]
    fn a_child_reaches_past_an_ancestor_without_an_app_to_the_root() {
        let mut records = ProgramStatusRecords::default();
        records.apply(report("deploy", ProgramStatusState::Working));
        records.apply(report("deploy/eu", ProgramStatusState::Working));
        let mut root = report("", ProgramStatusState::Working);
        root.app = "terraform".into();
        records.apply(root);

        assert_eq!(
            records.published().map(|published| published.app),
            Some("terraform".to_string())
        );
        records.apply(report("", ProgramStatusState::Clear));
        records.apply(report("deploy/eu", ProgramStatusState::Done));
        assert_eq!(
            records.published().map(|published| published.app),
            Some(String::new()),
            "without any ancestor app the field stays empty"
        );
    }

    #[test]
    fn the_revision_0_4_example_shows_us_east_with_the_root_app_deploy() {
        let mut records = ProgramStatusRecords::default();
        records.apply(build_with_app("", "deploy"));
        records.apply(report("us-east", ProgramStatusState::Working));

        assert_eq!(records.inherited_app("us-east").as_deref(), Some("deploy"));
    }

    #[test]
    fn an_own_app_is_never_replaced_by_an_ancestor() {
        let mut records = ProgramStatusRecords::default();
        records.apply(build_with_app("build", "cargo"));
        records.apply(build_with_app("build/test", "nextest"));

        assert_eq!(
            records.published().map(|published| published.app),
            Some("nextest".to_string())
        );
    }

    fn with_app(mut report: ProgramStatusReport, app: &str) -> ProgramStatusReport {
        report.app = app.to_string();
        report
    }

    fn subagent_blocked(id: &str, message: &str) -> ProgramStatusReport {
        let mut blocked = report(id, ProgramStatusState::Blocked);
        blocked.kind = Some(ProgramStatusKind::Permission);
        blocked.message = message.to_string();
        blocked
    }

    #[test]
    fn a_blocked_subagent_is_published_under_a_working_root_with_the_root_app() {
        let mut records = ProgramStatusRecords::default();
        records.apply(with_app(report("", ProgramStatusState::Working), "fx"));
        records.apply(subagent_blocked("subagent/a1", "Run the tests?"));

        let published = records.published().expect("a record");
        assert_eq!(published.state, ProgramStatusState::Blocked);
        assert_eq!(published.kind, Some(ProgramStatusKind::Permission));
        assert_eq!(published.message, "Run the tests?");
        assert_eq!(published.id, "subagent/a1");
        assert_eq!(published.app, "fx");
    }

    #[test]
    fn the_most_recent_blocked_subagent_wins_and_a_blocked_root_wins_over_both() {
        let mut records = ProgramStatusRecords::default();
        records.apply(with_app(report("", ProgramStatusState::Working), "fx"));
        records.apply(subagent_blocked("subagent/a1", "first"));
        records.apply(subagent_blocked("subagent/a2", "second"));
        assert_eq!(records.published().unwrap().message, "second");

        records.apply(subagent_blocked("subagent/a1", "first again"));
        assert_eq!(records.published().unwrap().message, "first again");

        let mut root = with_app(report("", ProgramStatusState::Blocked), "fx");
        root.message = "root".to_string();
        records.apply(root);
        let published = records.published().unwrap();
        assert_eq!(published.id, "");
        assert_eq!(published.message, "root");
    }

    #[test]
    fn a_cleared_subagent_returns_the_root_done_and_never_moves_the_turn_count() {
        let mut records = ProgramStatusRecords::default();
        records.apply(with_app(report("", ProgramStatusState::Done), "fx"));
        records.apply(subagent_blocked("subagent/a1", "Run?"));
        assert_eq!(
            records.published().unwrap().state,
            ProgramStatusState::Blocked
        );
        records.apply(report("subagent/a1", ProgramStatusState::Clear));
        assert_eq!(records.published().unwrap().state, ProgramStatusState::Done);

        let mut records = ProgramStatusRecords::default();
        records.apply(with_app(report("", ProgramStatusState::Working), "fx"));
        let turns = records.turns();
        records.apply(subagent_blocked("subagent/a1", "Run?"));
        records.apply(report("subagent/a1", ProgramStatusState::Clear));
        assert_eq!(records.turns(), turns);
        assert_eq!(
            records.published().unwrap().state,
            ProgramStatusState::Working
        );
    }

    #[test]
    fn only_a_blocked_descendant_escalates_over_an_idle_root() {
        for state in [ProgramStatusState::Working, ProgramStatusState::Error] {
            let mut records = ProgramStatusRecords::default();
            records.apply(with_app(report("", ProgramStatusState::Idle), "fx"));
            records.apply(report("subagent/a1", state));
            let published = records.published().unwrap();
            assert_eq!(published.state, ProgramStatusState::Idle, "{state:?}");
            assert_eq!(published.id, "", "{state:?}");
        }
    }

    #[test]
    fn a_root_only_program_publishes_its_current_record_in_every_state() {
        for state in [
            ProgramStatusState::Idle,
            ProgramStatusState::Working,
            ProgramStatusState::Done,
            ProgramStatusState::Blocked,
            ProgramStatusState::Error,
        ] {
            let mut records = ProgramStatusRecords::default();
            records.apply(with_app(report("", state), "claude"));
            assert_eq!(records.published().as_ref(), records.current(), "{state:?}");
        }
    }

    #[test]
    fn a_status_keeps_its_generation_until_it_is_removed_and_a_later_one_never_reuses_it() {
        let generations = |records: &ProgramStatusRecords| -> Vec<u64> {
            records
                .records()
                .map(ProgramStatusRecord::generation)
                .collect()
        };
        let mut records = ProgramStatusRecords::default();
        records.apply_at(report("a", ProgramStatusState::Working), 1_000);
        records.apply_at(report("b", ProgramStatusState::Working), 1_000);
        let first = generations(&records);
        assert!(first[0] < first[1], "{first:?}");
        records.apply_at(report("a", ProgramStatusState::Done), 1_000);
        assert_eq!(generations(&records), first);
        records.apply_at(report("a", ProgramStatusState::Clear), 1_000);
        records.apply_at(report("a", ProgramStatusState::Done), 1_000);
        let again = *generations(&records).last().unwrap();
        assert!(again > first[1]);
        records.full_reset();
        records.apply_at(report("a", ProgramStatusState::Done), 1_000);
        assert!(generations(&records)[0] > again);
        let mut next_program = ProgramStatusRecords::default();
        next_program.apply_at(report("a", ProgramStatusState::Done), 1_001);
        assert!(generations(&next_program)[0] > generations(&records)[0]);
    }
}
