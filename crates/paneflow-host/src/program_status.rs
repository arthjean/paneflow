use paneflow_terminal_ghostty::{ProgramStatusKind, ProgramStatusReport, ProgramStatusState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_PROGRAM_STATUS_RECORDS: usize = 256;

pub const MAX_DECLARED_MESSAGE_BYTES: usize = 2_048;

pub const MAX_DECLARED_LABEL_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredStatus {
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turns: u64,
}

fn is_zero(turns: &u64) -> bool {
    *turns == 0
}

impl DeclaredStatus {
    pub fn of(report: &ProgramStatusReport) -> Self {
        Self {
            state: state_wire(report.state).to_string(),
            kind: report.kind.map(|kind| kind_wire(kind).to_string()),
            progress: report.progress,
            app: bounded(&report.app, MAX_DECLARED_LABEL_BYTES),
            title: bounded(&report.title, MAX_DECLARED_LABEL_BYTES),
            message: bounded(&report.message, MAX_DECLARED_MESSAGE_BYTES),
            turns: 0,
        }
    }

    pub fn with_turns(mut self, turns: u64) -> Self {
        self.turns = turns;
        self
    }

    pub fn is(&self, state: ProgramStatusState) -> bool {
        self.state == state_wire(state)
    }

    pub fn awaits_acknowledgement(&self) -> bool {
        self.is(ProgramStatusState::Done) || self.is(ProgramStatusState::Error)
    }
}

fn bounded(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[derive(Debug)]
struct Record {
    report: ProgramStatusReport,
    updated: u64,
}

#[derive(Debug, Default)]
pub struct ProgramStatusRecords {
    records: Vec<Record>,
    clock: u64,
    turns: u64,
}

impl ProgramStatusRecords {
    pub fn apply(&mut self, report: ProgramStatusReport) {
        let was_working = self.is_working();
        self.record(report);
        if !was_working && self.is_working() {
            self.turns = self.turns.wrapping_add(1);
        }
    }

    pub fn turns(&self) -> u64 {
        self.turns
    }

    fn is_working(&self) -> bool {
        self.current()
            .is_some_and(|report| report.state == ProgramStatusState::Working)
    }

    fn record(&mut self, report: ProgramStatusReport) {
        if report.state == ProgramStatusState::Clear {
            self.clear_subtree(&report.id);
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        let updated = self.clock;
        if let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.report.id == report.id)
        {
            *record = Record { report, updated };
            return;
        }
        if self.records.len() >= MAX_PROGRAM_STATUS_RECORDS
            && let Some(stalest) = self
                .records
                .iter()
                .enumerate()
                .min_by_key(|(_, record)| record.updated)
                .map(|(index, _)| index)
        {
            self.records.swap_remove(stalest);
        }
        self.records.push(Record { report, updated });
    }

    pub fn release_finished_program(&mut self) {
        self.records.retain(|record| {
            matches!(
                record.report.state,
                ProgramStatusState::Done | ProgramStatusState::Error
            )
        });
    }

    pub fn acknowledge_seen(&mut self) {
        self.records.retain(|record| {
            !matches!(
                record.report.state,
                ProgramStatusState::Done | ProgramStatusState::Error
            )
        });
    }

    pub fn clear(&mut self) {
        self.records.clear();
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

    #[cfg(test)]
    pub(crate) fn reports(&self) -> impl Iterator<Item = &ProgramStatusReport> {
        self.records.iter().map(|record| &record.report)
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
        self.records
            .retain(|record| !is_within(&record.report.id, id));
    }
}

fn is_within(id: &str, subtree: &str) -> bool {
    id.strip_prefix(subtree)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub fn state_wire(state: ProgramStatusState) -> &'static str {
    match state {
        ProgramStatusState::Idle => "idle",
        ProgramStatusState::Working => "working",
        ProgramStatusState::Done => "done",
        ProgramStatusState::Blocked => "blocked",
        ProgramStatusState::Error => "error",
        ProgramStatusState::Clear => "clear",
    }
}

fn kind_wire(kind: ProgramStatusKind) -> &'static str {
    match kind {
        ProgramStatusKind::Permission => "permission",
        ProgramStatusKind::Question => "question",
        ProgramStatusKind::Auth => "auth",
    }
}

pub fn to_json(report: Option<&ProgramStatusReport>) -> Value {
    let Some(report) = report else {
        return Value::Null;
    };
    json!({
        "state": state_wire(report.state),
        "kind": report.kind.map(kind_wire),
        "progress": report.progress,
        "id": report.id,
        "app": report.app,
        "title": report.title,
        "message": report.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_finished_program_releases_working_blocked_and_idle_but_keeps_done_and_error() {
        let mut records = ProgramStatusRecords::default();
        every_state(&mut records);

        records.release_finished_program();

        assert_eq!(ids(&records), ["c", "d"]);
    }

    #[test]
    fn a_seen_acknowledgement_removes_done_and_error_only() {
        let mut records = ProgramStatusRecords::default();
        every_state(&mut records);

        records.acknowledge_seen();

        assert_eq!(ids(&records), ["a", "b", "e"]);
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
    fn ten_thousand_distinct_ids_stay_bounded_and_fast() {
        let mut records = ProgramStatusRecords::default();
        let started = std::time::Instant::now();
        for index in 0..10_000 {
            records.apply(report(&format!("job{index}"), ProgramStatusState::Working));
        }

        assert_eq!(records.len(), MAX_PROGRAM_STATUS_RECORDS);
        assert!(records.records.capacity() <= MAX_PROGRAM_STATUS_RECORDS * 2);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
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

    #[test]
    fn a_declared_status_bounds_its_text_on_a_char_boundary() {
        let mut blocked = report("tf", ProgramStatusState::Blocked);
        blocked.kind = Some(ProgramStatusKind::Question);
        blocked.progress = Some(40);
        blocked.message = "é".repeat(MAX_DECLARED_MESSAGE_BYTES);
        blocked.app = "a".repeat(MAX_DECLARED_LABEL_BYTES + 10);

        let declared = DeclaredStatus::of(&blocked);

        assert_eq!(declared.state, "blocked");
        assert_eq!(declared.kind.as_deref(), Some("question"));
        assert_eq!(declared.progress, Some(40));
        assert_eq!(declared.message.len(), MAX_DECLARED_MESSAGE_BYTES);
        assert_eq!(declared.app.len(), MAX_DECLARED_LABEL_BYTES);
        assert!(!declared.awaits_acknowledgement());
    }

    #[test]
    fn the_json_capture_names_state_and_kind_on_the_wire() {
        let mut blocked = report("tf", ProgramStatusState::Blocked);
        blocked.kind = Some(ProgramStatusKind::Permission);
        blocked.message = "Apply?".into();

        assert_eq!(
            to_json(Some(&blocked)),
            json!({
                "state": "blocked",
                "kind": "permission",
                "progress": null,
                "id": "tf",
                "app": "",
                "title": "",
                "message": "Apply?",
            })
        );
        assert_eq!(to_json(None), Value::Null);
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
}
