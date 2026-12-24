use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_terminal_ghostty::ProgramStatusReport;

use crate::host::{ScanTarget, SessionHost};
use crate::manifest::HostedSessionRuntime;
use crate::pane_facts::{PaneFacts, described};
use crate::process::ProcessIdentity;
use crate::program_status::{DeclaredStatus, ReportCounts, declared_by};
use crate::runtime::ViewportScan;
use crate::runtime_observer::{
    ForegroundCache, ForegroundCommand, ForegroundRuntime, RuntimeObservation,
};

const VIEWPORT_SCAN_BUDGET: Duration = Duration::from_millis(250);
const OBSERVATION_SETTLE: Duration = Duration::from_millis(1_500);
pub const FACTS_READS_AFTER_ACTIVITY: u8 = 5;
const FACTS_READS_AFTER_A_PROGRAM_SIGNAL: u8 = 2;
const LATE_FACTS_READS: u32 = 11;

#[derive(Debug, Default)]
pub struct ViewportTracker {
    declared_status: Option<DeclaredStatus>,
    program_status_capable: bool,
    program_status_reported: bool,
    facts: PaneFacts,
    scanned_resets: u64,
    observation: Option<RuntimeObservation>,
    foreground: ForegroundCache,
    scanned_output_end: Option<u64>,
    terminal_signals: Option<[Option<u64>; 3]>,
    observation_settles_at: Option<Instant>,
    facts_read_at: Option<Instant>,
    facts_reads_owed: u8,
    late_facts_reads: u32,
    program_signal: Option<u64>,
    detected_commands: DetectedCommands,
}

#[derive(Debug, Default)]
struct DetectedCommands(Vec<ForegroundCommand>);

impl DetectedCommands {
    fn fresh(&mut self, commands: &[ForegroundCommand]) -> Vec<ForegroundCommand> {
        let fresh = commands
            .iter()
            .filter(|command| !self.0.contains(command))
            .cloned()
            .collect();
        self.0 = commands.to_vec();
        fresh
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ScreenView<'a> {
    pub title: Option<&'a str>,
    pub program_status: Option<&'a ProgramStatusReport>,
    pub program_counts: ReportCounts,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
}

impl<'a> ScreenView<'a> {
    pub fn of(scan: &'a ViewportScan) -> Self {
        Self {
            title: scan.title.as_deref(),
            program_status: scan.program_status.as_ref(),
            program_counts: ReportCounts {
                turns: scan.program_turns,
                finished: scan.program_finished,
                errors: scan.program_errors,
            },
            program_status_capable: scan.program_status_capable,
            program_status_reported: scan.program_status_reported,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportEdges {
    pub declared_status: Option<DeclaredStatus>,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
    pub observed_runtime: Option<RuntimeObservation>,
    pub write_due: bool,
}

impl ViewportTracker {
    pub fn terminal_signals_changed(&mut self, signals: [Option<u64>; 3]) -> bool {
        let changed = self.terminal_signals.is_some_and(|held| held != signals);
        self.terminal_signals = Some(signals);
        if changed {
            self.facts_reads_owed = FACTS_READS_AFTER_ACTIVITY;
            self.late_facts_reads = 0;
        }
        changed
    }

    pub fn note_program_signal(&mut self, signal: Option<u64>) -> bool {
        let changed = self.program_signal.is_some() && self.program_signal != signal;
        if changed {
            self.facts_reads_owed = self
                .facts_reads_owed
                .max(FACTS_READS_AFTER_A_PROGRAM_SIGNAL);
            if signal.is_none() {
                self.late_facts_reads = 0;
            }
        }
        self.program_signal = signal;
        changed
    }

    pub fn scan_due(&self, output_end: u64) -> bool {
        self.scanned_output_end != Some(output_end)
    }

    pub fn observe_foreground(
        &mut self,
        session_leader: ProcessIdentity,
        foreground_process_group: Option<i32>,
        program_status_capable: bool,
        is_launcher: impl Fn(u32, &str) -> bool,
    ) -> Option<RuntimeObservation> {
        let walked = self
            .foreground
            .observe(session_leader, foreground_process_group, is_launcher);
        held_unless_disproved(
            self.observation.as_ref(),
            walked,
            program_status_capable,
            |held| held.process().is_provably_live(),
        )
    }

    pub fn commands_to_detect(&mut self) -> Vec<ForegroundCommand> {
        self.detected_commands.fresh(self.foreground.commands())
    }

    pub fn observation_settle_due(&self, now: Instant) -> bool {
        self.observation_settles_at.is_some_and(|at| now >= at)
    }

    pub fn facts_refresh_due(&self, now: Instant, refresh: Duration) -> bool {
        self.facts_read_at.is_none_or(|read_at| {
            self.wait_before_the_next_facts_read(refresh)
                .is_some_and(|wait| now.saturating_duration_since(read_at) >= wait)
        })
    }

    fn wait_before_the_next_facts_read(&self, refresh: Duration) -> Option<Duration> {
        if self.facts_reads_owed > 0 {
            return Some(refresh);
        }
        (self.late_facts_reads < LATE_FACTS_READS)
            .then(|| refresh.saturating_mul(2 << self.late_facts_reads))
    }

    pub fn record_facts_read(&mut self, now: Instant) {
        if self.facts_reads_owed > 0 {
            self.facts_reads_owed -= 1;
        } else if self.facts_read_at.is_some() {
            self.late_facts_reads = self.late_facts_reads.saturating_add(1);
        }
        self.facts_read_at = Some(now);
    }

    pub fn schedule_observation_settle(&mut self, output_moved: bool, now: Instant) {
        self.observation_settles_at =
            (output_moved && self.observation.is_none()).then(|| now + OBSERVATION_SETTLE);
    }

    pub fn record_scanned_output(&mut self, output_end: u64) {
        self.scanned_output_end = Some(output_end);
    }

    pub fn declared_rescan_due(&self, resets: u64) -> bool {
        self.scanned_resets != resets
    }

    pub fn record_scanned_terminal(&mut self, resets: u64) {
        self.scanned_resets = resets;
    }

    pub fn record_facts(&mut self, facts: &PaneFacts) -> bool {
        if self.facts == *facts {
            return false;
        }
        self.facts.clone_from(facts);
        true
    }

    pub fn observe(
        &mut self,
        view: ScreenView<'_>,
        observation: Option<RuntimeObservation>,
    ) -> ViewportEdges {
        let status_app = view
            .program_status
            .map(|report| report.app.as_str())
            .filter(|app| !app.is_empty());
        let observation = observation.filter(|observed| {
            observed.confirmed_by(status_app)
                || self
                    .observation
                    .as_ref()
                    .is_some_and(|held| held.identity() == observed.identity())
        });
        let declared_status = view
            .program_status
            .map(|report| declared_by(report, view.program_counts));

        let write_due = declared_status != self.declared_status
            || view.program_status_capable != self.program_status_capable
            || view.program_status_reported != self.program_status_reported
            || observation != self.observation;

        self.declared_status.clone_from(&declared_status);
        self.program_status_capable = view.program_status_capable;
        self.program_status_reported = view.program_status_reported;
        self.observation.clone_from(&observation);

        ViewportEdges {
            declared_status,
            program_status_capable: view.program_status_capable,
            program_status_reported: view.program_status_reported,
            observed_runtime: observation,
            write_due,
        }
    }
}

fn held_unless_disproved(
    held: Option<&RuntimeObservation>,
    walked: ForegroundRuntime,
    program_status_capable: bool,
    provably_live: impl FnOnce(&RuntimeObservation) -> bool,
) -> Option<RuntimeObservation> {
    let walk_may_miss_it = match walked {
        ForegroundRuntime::Observed(Some(observation)) => return Some(observation),
        ForegroundRuntime::Observed(None) => program_status_capable,
        ForegroundRuntime::Unobservable => true,
    };
    held.filter(|held| walk_may_miss_it && provably_live(held))
        .cloned()
}

pub fn spawn(host: &Arc<SessionHost>) {
    let weak = Arc::downgrade(host);
    let period = host.timings().scan_period();
    let spawned = std::thread::Builder::new()
        .name("paneflow-host-viewport".into())
        .spawn(move || scan_loop(weak, period));
    if let Err(error) = spawned {
        log::warn!("paneflow-host: cannot start the viewport scan: {error}");
    }
}

type TrackerKey = (SessionId, SessionGeneration);

#[derive(Default)]
struct PromptStarts {
    count: Mutex<u64>,
    changed: Condvar,
}

fn prompt_starts() -> &'static PromptStarts {
    static STARTS: OnceLock<PromptStarts> = OnceLock::new();
    STARTS.get_or_init(PromptStarts::default)
}

pub(crate) fn note_prompt_start() {
    let starts = prompt_starts();
    *starts.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
    starts.changed.notify_all();
}

fn wait_for_next_scan(prompts_seen: &mut u64, period: Duration) {
    let starts = prompt_starts();
    let count = starts.count.lock().unwrap_or_else(PoisonError::into_inner);
    let (count, _) = starts
        .changed
        .wait_timeout_while(count, period, |count| *count == *prompts_seen)
        .unwrap_or_else(PoisonError::into_inner);
    *prompts_seen = *count;
}

fn scan_loop(host: Weak<SessionHost>, period: Duration) {
    let mut trackers: BTreeMap<TrackerKey, ViewportTracker> = BTreeMap::new();
    let mut prompts_seen = 0;
    loop {
        wait_for_next_scan(&mut prompts_seen, period);
        let Some(host) = host.upgrade() else {
            return;
        };
        scan_once(&host, &mut trackers);
        host.count_viewport_scan();
    }
}

fn scan_once(host: &Arc<SessionHost>, trackers: &mut BTreeMap<TrackerKey, ViewportTracker>) {
    let targets = host.live_scan_targets();
    let held = trackers.len();
    let mut programs_changed = false;
    let mut terminals_moved = false;
    trackers.retain(|(session, generation), _| {
        targets
            .iter()
            .any(|target| target.session == *session && target.generation == *generation)
    });
    programs_changed |= trackers.len() != held;
    for target in targets {
        let key = (target.session.clone(), target.generation);
        let signals = [
            target.runtime.output_changed_at_ms(),
            target.runtime.bell_at_ms(),
            target.runtime.input_at_ms(),
        ];
        programs_changed |= !trackers.contains_key(&key);
        let tracker = trackers.entry(key.clone()).or_default();
        let signals_changed = tracker.terminal_signals_changed(signals);
        terminals_moved |= signals_changed;
        programs_changed |= tracker.note_program_signal(target.runtime.program_signal());
        let announced = scan_target(host, trackers, &target, key);
        if signals_changed && !announced {
            host.announce_session_change(&target.session);
        }
    }
    host.publish_resume_changes();
    if programs_changed {
        host.port_watch().note_process_change();
    } else if terminals_moved {
        host.port_watch().note_activity();
    }
}

fn scan_target(
    host: &Arc<SessionHost>,
    trackers: &mut BTreeMap<TrackerKey, ViewportTracker>,
    target: &ScanTarget,
    key: TrackerKey,
) -> bool {
    let output_end = target.runtime.stream().end_offset();
    let resets = target.runtime.resets();
    let now = Instant::now();
    if trackers.get(&key).is_some_and(|tracker| {
        !tracker.scan_due(output_end)
            && !tracker.declared_rescan_due(resets)
            && !tracker.observation_settle_due(now)
            && !tracker.facts_refresh_due(now, host.timings().facts_refresh)
    }) {
        return false;
    }
    let Ok(scan) = target.runtime.viewport_scan(VIEWPORT_SCAN_BUDGET) else {
        return false;
    };
    publish_scan(
        host,
        trackers,
        target,
        key,
        scan,
        ScanRead {
            output_end,
            resets,
            at: now,
        },
    )
}

struct ScanRead {
    output_end: u64,
    resets: u64,
    at: Instant,
}

fn publish_scan(
    host: &Arc<SessionHost>,
    trackers: &mut BTreeMap<TrackerKey, ViewportTracker>,
    target: &ScanTarget,
    key: TrackerKey,
    scan: ViewportScan,
    read: ScanRead,
) -> bool {
    let ScanRead {
        output_end,
        resets,
        at: now,
    } = read;
    let tracker = trackers.entry(key).or_default();
    let output_moved = tracker.scan_due(output_end);
    let observation = target.runtime.process().and_then(|leader| {
        tracker.observe_foreground(
            leader,
            scan.foreground_process_group,
            scan.program_status_capable,
            |pid, name| target.is_launcher(pid, name),
        )
    });
    let commands = tracker.commands_to_detect();
    if !commands.is_empty() {
        host.detect_foreground_programs(target, &commands);
    }
    let edges = tracker.observe(ScreenView::of(&scan), observation);
    let facts = PaneFacts {
        title_owner: scan.title_owner.clone(),
        foreground: scan
            .far_foreground
            .clone()
            .or_else(|| scan.foreground.as_ref().map(described)),
        program_records: scan.program_records.clone(),
    };
    let foreground_moved = tracker.facts.foreground != facts.foreground;
    let facts_moved = tracker.record_facts(&facts);
    tracker.record_facts_read(now);
    tracker.schedule_observation_settle(output_moved, now);
    tracker.record_scanned_output(output_end);
    tracker.record_scanned_terminal(resets);
    if !edges.write_due && !facts_moved {
        return false;
    }
    if foreground_moved {
        let ancestors = facts
            .foreground
            .as_ref()
            .zip(target.runtime.process())
            .map(|(foreground, child)| crate::process_info::ancestors_of(foreground.pid, child))
            .unwrap_or_default();
        host.note_ancestors(target, ancestors);
    }
    let title_sequence = scan.title_sequence;
    let front_wrappers = scan
        .job
        .as_ref()
        .zip(scan.foreground.as_ref())
        .map(|(job, shown)| job.wrappers_of(shown.pid))
        .unwrap_or_default();
    host.commit_scan(target, &front_wrappers, |record| {
        let title_owner = if target.runtime.title_sequence() == title_sequence {
            facts.title_owner
        } else {
            record.facts.title_owner.take()
        };
        record.facts = PaneFacts {
            title_owner,
            ..facts
        };
        record.declared_status = edges.declared_status;
        record.program_status_capable = edges.program_status_capable;
        record.program_status_reported = edges.program_status_reported;
        let launch_binding = record
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.launch_binding.clone());
        record.runtime = match (edges.observed_runtime, launch_binding) {
            (None, None) => None,
            (current_observation, launch_binding) => Some(HostedSessionRuntime {
                current_observation,
                launch_binding,
            }),
        };
    }) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::pane_facts::ProcessRef;
    use paneflow_terminal_ghostty::ProgramStatusState;

    const FACTS_REFRESH: Duration = crate::HostTimings::DEFAULT.facts_refresh;

    fn observe(
        tracker: &mut ViewportTracker,
        observation: Option<RuntimeObservation>,
    ) -> ViewportEdges {
        tracker.observe(ScreenView::default(), observation)
    }

    const CLAUDE: &str = "com.anthropic.claude-code";

    fn declared(state: ProgramStatusState, message: &str) -> ProgramStatusReport {
        ProgramStatusReport {
            state,
            kind: None,
            progress: None,
            id: String::new(),
            app: String::new(),
            title: String::new(),
            message: message.to_string(),
        }
    }

    fn observe_declared(
        tracker: &mut ViewportTracker,
        report: Option<&ProgramStatusReport>,
    ) -> ViewportEdges {
        tracker.observe(
            ScreenView {
                program_status: report,
                ..ScreenView::default()
            },
            None,
        )
    }

    fn command(pid: u32, started_at: u64, argv: &[&str]) -> ForegroundCommand {
        ForegroundCommand {
            pid,
            started_at,
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

    #[test]
    fn a_command_is_examined_once_while_it_keeps_its_argv() {
        let mut detected = DetectedCommands::default();
        let grok = command(4242, 7, &["grok", "--model", "x"]);
        assert_eq!(
            detected.fresh(std::slice::from_ref(&grok)),
            std::slice::from_ref(&grok)
        );
        assert!(detected.fresh(std::slice::from_ref(&grok)).is_empty());
        assert!(detected.fresh(&[]).is_empty());
        assert_eq!(
            detected.fresh(std::slice::from_ref(&grok)),
            [grok],
            "a command that left the job and came back is examined again"
        );
    }

    #[test]
    fn a_command_that_execs_in_place_is_examined_again_under_its_new_argv() {
        let mut detected = DetectedCommands::default();
        let launcher = command(4242, 7, &["bash", "-c", "read -r _; exec grok"]);
        let shell = command(4000, 3, &["bash"]);
        assert_eq!(
            detected.fresh(&[shell.clone(), launcher.clone()]),
            [shell.clone(), launcher]
        );
        let grok = command(4242, 7, &["grok"]);
        assert_eq!(
            detected.fresh(&[shell, grok.clone()]),
            [grok],
            "same pid and start time, new argv"
        );
    }

    #[test]
    fn a_declared_status_is_published_and_written_only_when_it_changes() {
        let mut tracker = ViewportTracker::default();
        let mut blocked = declared(ProgramStatusState::Blocked, "Apply the plan?");
        blocked.kind = Some(paneflow_terminal_ghostty::ProgramStatusKind::Permission);
        blocked.app = "terraform".to_string();

        let edges = observe_declared(&mut tracker, Some(&blocked));

        assert_eq!(
            edges.declared_status,
            Some(DeclaredStatus {
                state: "blocked".to_string(),
                kind: Some("permission".to_string()),
                progress: None,
                app: "terraform".to_string(),
                title: String::new(),
                message: "Apply the plan?".to_string(),
                ..DeclaredStatus::default()
            })
        );
        assert!(edges.write_due);

        let edges = observe_declared(&mut tracker, Some(&blocked));
        assert!(!edges.write_due, "an unchanged status is not written again");

        let working = declared(ProgramStatusState::Working, "");
        let edges = observe_declared(&mut tracker, Some(&working));
        assert_eq!(
            edges.declared_status.map(|status| status.state),
            Some("working".to_string())
        );
        assert!(edges.write_due, "a status change alone is written");

        let edges = observe_declared(&mut tracker, None);
        assert_eq!(edges.declared_status, None);
        assert!(edges.write_due, "a removed record is written");
    }

    #[test]
    fn a_turn_that_started_and_ended_between_two_scans_is_written() {
        let mut tracker = ViewportTracker::default();
        let done = declared(ProgramStatusState::Done, "");
        let observe_turns = |tracker: &mut ViewportTracker, turns: u64| {
            tracker.observe(
                ScreenView {
                    program_status: Some(&done),
                    program_counts: ReportCounts {
                        turns,
                        ..ReportCounts::default()
                    },
                    ..ScreenView::default()
                },
                None,
            )
        };
        observe_turns(&mut tracker, 1);
        assert!(!observe_turns(&mut tracker, 1).write_due);

        let edges = observe_turns(&mut tracker, 2);
        assert!(
            edges.write_due,
            "the same state after a new turn is an edge"
        );
        assert_eq!(edges.declared_status.map(|status| status.turns), Some(2));
    }

    #[test]
    fn a_capability_change_alone_is_published_and_written_once() {
        let mut tracker = ViewportTracker::default();
        let observe_capable = |tracker: &mut ViewportTracker, capable: bool| {
            tracker.observe(
                ScreenView {
                    program_status_capable: capable,
                    program_status_reported: false,
                    ..ScreenView::default()
                },
                None,
            )
        };
        observe_capable(&mut tracker, false);

        let edges = observe_capable(&mut tracker, true);
        assert!(edges.program_status_capable);
        assert_eq!(edges.declared_status, None);
        assert!(edges.write_due, "the answered query alone is written");

        let edges = observe_capable(&mut tracker, true);
        assert!(edges.program_status_capable);
        assert!(
            !edges.write_due,
            "an unchanged capability is not written again"
        );

        let edges = observe_capable(&mut tracker, false);
        assert!(!edges.program_status_capable);
        assert!(edges.write_due, "losing it at the next program is written");
    }

    #[test]
    fn a_manual_reset_rescans_whatever_the_declared_state() {
        let mut tracker = ViewportTracker::default();
        let blocked = declared(ProgramStatusState::Blocked, "Apply?");
        observe_declared(&mut tracker, Some(&blocked));
        tracker.record_scanned_terminal(0);
        assert!(!tracker.declared_rescan_due(0));
        assert!(tracker.declared_rescan_due(1));
        tracker.record_scanned_terminal(1);
        assert!(!tracker.declared_rescan_due(1));
    }

    fn foreground(pid: u32, name: &str, cwd: &str) -> PaneFacts {
        PaneFacts {
            foreground: Some(crate::pane_facts::ForegroundProcess {
                pid,
                name: name.to_string(),
                argv0: Some(name.to_string()),
                cwd: Some(cwd.to_string()),
            }),
            ..PaneFacts::default()
        }
    }

    #[test]
    fn a_quiet_pane_is_read_each_second_then_ever_later_and_then_left_alone_for_good() {
        let mut tracker = ViewportTracker::default();
        let signals = [Some(1), None, None];
        assert!(!tracker.terminal_signals_changed(signals));
        let mut now = Instant::now();
        assert!(
            tracker.facts_refresh_due(now, FACTS_REFRESH),
            "a new pane is read at once"
        );
        tracker.record_facts_read(now);
        now += FACTS_REFRESH;

        assert!(tracker.terminal_signals_changed([Some(1), None, Some(2)]));
        for read in 0..FACTS_READS_AFTER_ACTIVITY {
            assert!(
                tracker.facts_refresh_due(now, FACTS_REFRESH),
                "read {read} after a key"
            );
            tracker.record_facts_read(now);
            assert!(
                !tracker.facts_refresh_due(now + FACTS_REFRESH / 2, FACTS_REFRESH),
                "the read after read {read} waits a second"
            );
            now += FACTS_REFRESH;
        }
        now -= FACTS_REFRESH;
        let went_quiet = now;
        let late_waits: Vec<Duration> = std::iter::from_fn(|| {
            let wait = tracker.wait_before_the_next_facts_read(FACTS_REFRESH)?;
            now += wait;
            assert!(tracker.facts_refresh_due(now, FACTS_REFRESH));
            tracker.record_facts_read(now);
            Some(wait)
        })
        .take(100)
        .collect();
        assert_eq!(late_waits.len(), LATE_FACTS_READS as usize);
        assert_eq!(late_waits[0], FACTS_REFRESH * 2);
        assert!(late_waits.windows(2).all(|pair| pair[1] == pair[0] * 2));
        assert!(now - went_quiet > Duration::from_secs(60 * 60));
        assert!(
            !tracker.facts_refresh_due(now + Duration::from_secs(24 * 60 * 60), FACTS_REFRESH),
            "a pane that stays idle is never read again"
        );

        assert!(tracker.terminal_signals_changed([Some(1), None, Some(3)]));
        assert!(
            tracker.facts_refresh_due(now + FACTS_REFRESH, FACTS_REFRESH),
            "a key brings the reads back"
        );
    }

    fn spend_every_read(tracker: &mut ViewportTracker, now: Instant) {
        while tracker.facts_refresh_due(now, Duration::ZERO) {
            tracker.record_facts_read(now);
        }
    }

    #[test]
    fn a_program_signal_that_moves_brings_two_reads_to_a_pane_left_alone_and_a_still_one_none() {
        let mut tracker = ViewportTracker::default();
        let now = Instant::now();
        tracker.note_program_signal(None);
        tracker.note_program_signal(Some(1));
        spend_every_read(&mut tracker, now);

        tracker.note_program_signal(Some(1));
        assert!(!tracker.facts_refresh_due(now, Duration::ZERO));

        tracker.note_program_signal(Some(2));
        for _ in 0..FACTS_READS_AFTER_A_PROGRAM_SIGNAL {
            assert!(tracker.facts_refresh_due(now + FACTS_REFRESH, FACTS_REFRESH));
            tracker.record_facts_read(now);
        }
        assert!(!tracker.facts_refresh_due(now, Duration::ZERO));
    }

    #[test]
    fn a_program_signal_that_is_lost_gives_a_pane_left_alone_its_late_reads_back() {
        let mut tracker = ViewportTracker::default();
        let now = Instant::now();
        tracker.note_program_signal(Some(1));
        spend_every_read(&mut tracker, now);

        tracker.note_program_signal(None);
        for _ in 0..FACTS_READS_AFTER_A_PROGRAM_SIGNAL {
            tracker.record_facts_read(now);
        }
        assert_eq!(
            tracker.wait_before_the_next_facts_read(FACTS_REFRESH),
            Some(FACTS_REFRESH * 2)
        );
        spend_every_read(&mut tracker, now);

        tracker.note_program_signal(None);
        assert!(!tracker.facts_refresh_due(now, Duration::ZERO));
    }

    #[test]
    fn a_zero_facts_refresh_reads_an_active_pane_at_every_scan_until_its_reads_are_spent() {
        let mut tracker = ViewportTracker::default();
        assert!(!tracker.terminal_signals_changed([Some(1), None, None]));
        let now = Instant::now();
        tracker.record_facts_read(now);
        assert!(tracker.terminal_signals_changed([Some(2), None, None]));
        for read in 0..u32::from(FACTS_READS_AFTER_ACTIVITY) + LATE_FACTS_READS {
            assert!(
                tracker.facts_refresh_due(now, Duration::ZERO),
                "read {read} is due at once"
            );
            tracker.record_facts_read(now);
        }
        assert!(
            !tracker.facts_refresh_due(now, Duration::ZERO),
            "a spent pane is not read again"
        );
    }

    #[test]
    fn unchanged_facts_are_not_published_again_and_each_change_is() {
        let mut tracker = ViewportTracker::default();
        assert!(!tracker.record_facts(&PaneFacts::default()));
        assert!(tracker.record_facts(&foreground(10, "pwsh", "/a")));
        assert!(
            !tracker.record_facts(&foreground(10, "pwsh", "/a")),
            "a second scan without a change publishes nothing"
        );
        assert!(
            tracker.record_facts(&foreground(10, "pwsh", "/b")),
            "a cd in the foreground process is a change"
        );
        assert!(
            tracker.record_facts(&foreground(11, "node", "/b")),
            "a new foreground process is a change"
        );
    }

    #[test]
    fn the_current_process_is_described_with_its_argv0_and_its_cwd() {
        let owner = ProcessRef {
            pid: std::process::id(),
            name: "harness".to_string(),
        };

        let described = described(&owner);

        assert_eq!(described.pid, owner.pid);
        assert_eq!(described.name, "harness");
        assert!(described.argv0.is_some());
        let cwd = std::env::current_dir().expect("cwd");
        assert_eq!(described.cwd.map(std::path::PathBuf::from), Some(cwd));
    }

    #[test]
    fn a_process_whose_argv_cannot_be_read_is_published_with_its_name_alone() {
        let mut exited = std::process::Command::new(std::env::current_exe().expect("harness"))
            .args(["--exact", "no_such_test", "--list"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("the harness spawns");
        let pid = exited.id();
        exited.wait().expect("the harness exits");
        let owner = ProcessRef {
            pid,
            name: "system".to_string(),
        };

        let described = described(&owner);

        assert_eq!(described.name, "system");
        assert_eq!(described.argv0, None);
    }

    fn claude_observation() -> RuntimeObservation {
        RuntimeObservation {
            id: CLAUDE.to_string(),
            pid: 42,
            pid_started_at: Some(7),
            process_group: 42,
            process_name: "claude".to_string(),
            argv: Some(vec!["claude".to_string()]),
        }
    }

    #[test]
    fn a_session_without_new_output_is_not_rescanned_until_bytes_arrive() {
        let mut tracker = ViewportTracker::default();
        assert!(tracker.scan_due(0));
        observe(&mut tracker, None);
        tracker.record_scanned_output(0);
        assert!(!tracker.scan_due(0));
        assert!(tracker.scan_due(12));
        tracker.record_scanned_output(12);
        assert!(!tracker.scan_due(12));
    }

    #[test]
    fn a_steady_scan_costs_zero_manifest_writes() {
        let mut tracker = ViewportTracker::default();
        let writes = (0..20)
            .filter(|_| observe(&mut tracker, None).write_due)
            .count();
        assert_eq!(writes, 0);
    }

    fn fx_observation() -> RuntimeObservation {
        RuntimeObservation {
            id: "sh.fx.cli".to_string(),
            pid: 77,
            pid_started_at: Some(9),
            process_group: 77,
            process_name: "fx".to_string(),
            argv: Some(vec!["fx".to_string()]),
        }
    }

    #[test]
    fn an_fx_process_titled_like_the_agent_is_no_agent_until_it_reports_app_fx() {
        let mut tracker = ViewportTracker::default();
        for title in [None, Some("fx data.json"), Some("fx v0.0.12 | paneflow")] {
            let edges = tracker.observe(fx_view(title, None), Some(fx_observation()));
            assert_eq!(edges.observed_runtime, None, "{title:?}");
        }

        let working = fx_report(ProgramStatusState::Working, "fx");
        let agent = tracker.observe(
            fx_view(Some("fx v0.0.12 | paneflow"), Some(&working)),
            Some(fx_observation()),
        );
        assert_eq!(agent.observed_runtime, Some(fx_observation()));
        assert!(agent.write_due);
    }

    fn fx_view<'a>(
        title: Option<&'a str>,
        report: Option<&'a ProgramStatusReport>,
    ) -> ScreenView<'a> {
        ScreenView {
            title,
            program_status: report,
            program_counts: ReportCounts::default(),
            program_status_capable: report.is_some(),
            program_status_reported: false,
        }
    }

    fn fx_report(state: ProgramStatusState, app: &str) -> ProgramStatusReport {
        let mut report = declared(state, "");
        report.app = app.to_string();
        report
    }

    #[test]
    fn an_fx_process_is_confirmed_by_its_osc_7501_app_and_held_for_its_life() {
        let mut tracker = ViewportTracker::default();
        let idle = fx_report(ProgramStatusState::Idle, "fx");
        let confirmed = tracker.observe(
            fx_view(Some("Fix the parser"), Some(&idle)),
            Some(fx_observation()),
        );
        assert_eq!(confirmed.observed_runtime, Some(fx_observation()));

        let held = tracker.observe(
            fx_view(Some("Fix the parser"), None),
            Some(fx_observation()),
        );
        assert_eq!(
            held.observed_runtime,
            Some(fx_observation()),
            "the confirmation holds once the record is gone"
        );

        let mut next = fx_observation();
        next.pid = 78;
        let successor = tracker.observe(fx_view(None, None), Some(next));
        assert_eq!(
            successor.observed_runtime, None,
            "a new fx process is confirmed again"
        );
    }

    #[test]
    fn a_foreign_or_missing_app_never_confirms_an_fx_process() {
        let mut tracker = ViewportTracker::default();
        for app in ["jq", ""] {
            let report = fx_report(ProgramStatusState::Working, app);
            let edges = tracker.observe(fx_view(None, Some(&report)), Some(fx_observation()));
            assert_eq!(edges.observed_runtime, None, "{app:?}");
        }
        let edges = tracker.observe(fx_view(None, None), Some(fx_observation()));
        assert_eq!(edges.observed_runtime, None);
    }

    #[test]
    fn a_walk_that_no_longer_reaches_a_live_agent_keeps_its_identity_until_disproved() {
        let held = claude_observation();
        let live = |_: &RuntimeObservation| true;
        let gone = |_: &RuntimeObservation| false;
        let mut other = claude_observation();
        other.pid += 1;

        assert_eq!(
            held_unless_disproved(Some(&held), ForegroundRuntime::Unobservable, false, live),
            Some(held.clone())
        );
        assert_eq!(
            held_unless_disproved(Some(&held), ForegroundRuntime::Observed(None), true, live),
            Some(held.clone())
        );
        assert_eq!(
            held_unless_disproved(
                Some(&held),
                ForegroundRuntime::Observed(Some(other.clone())),
                true,
                live
            ),
            Some(other)
        );
        assert_eq!(
            held_unless_disproved(Some(&held), ForegroundRuntime::Observed(None), false, live),
            None,
            "a shell prompt since the report releases the identity"
        );
        assert_eq!(
            held_unless_disproved(Some(&held), ForegroundRuntime::Unobservable, true, gone),
            None,
            "an agent process that is gone releases the identity"
        );
        assert_eq!(
            held_unless_disproved(None, ForegroundRuntime::Unobservable, true, live),
            None
        );
    }

    #[test]
    fn an_unchanged_observation_is_not_an_edge_and_a_change_writes_once() {
        let mut tracker = ViewportTracker::default();
        observe(&mut tracker, Some(claude_observation()));
        let steady = observe(&mut tracker, Some(claude_observation()));
        assert!(!steady.write_due);

        let mut moved = claude_observation();
        moved.pid = 43;
        let changed = observe(&mut tracker, Some(moved.clone()));
        assert!(changed.write_due);
        assert_eq!(changed.observed_runtime, Some(moved.clone()));
        let settled = observe(&mut tracker, Some(moved));
        assert!(!settled.write_due);
    }

    #[test]
    fn an_unobserved_scan_after_output_rescans_once_the_process_listing_settles() {
        let mut tracker = ViewportTracker::default();
        let scanned = Instant::now();
        tracker.schedule_observation_settle(true, scanned);
        assert!(!tracker.observation_settle_due(scanned));
        let settled = scanned + OBSERVATION_SETTLE;
        assert!(tracker.observation_settle_due(settled));

        tracker.schedule_observation_settle(false, settled);
        assert!(
            !tracker.observation_settle_due(settled + OBSERVATION_SETTLE * 4),
            "the settling rescan is not repeated without new output"
        );
    }

    const RELEASE_CYCLES: usize = 1;
    const RELEASE_DEADLINE: Duration = Duration::from_secs(20);

    #[cfg(windows)]
    fn prompt_marking_shell() -> crate::host::CreateSession {
        crate::host::CreateSession {
            shell: Some("cmd.exe".to_string()),
            args: vec!["/Q".to_string(), "/D".to_string()],
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(100),
            rows: Some(24),
            ..crate::host::CreateSession::default()
        }
    }

    #[cfg(unix)]
    fn prompt_marking_shell() -> crate::host::CreateSession {
        crate::host::CreateSession {
            shell: Some("/bin/sh".to_string()),
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(100),
            rows: Some(24),
            ..crate::host::CreateSession::default()
        }
    }

    #[cfg(windows)]
    fn prompt_marking_command() -> Vec<u8> {
        b"prompt $E]133;A$E\\$G\r\n".to_vec()
    }

    #[cfg(unix)]
    fn prompt_marking_command() -> Vec<u8> {
        b"PS1=\"$(printf '\\033]133;A\\007')$ \"\r".to_vec()
    }

    #[cfg(windows)]
    fn fake_agent_command(bin: &std::path::Path) -> Vec<u8> {
        let claude = bin.join("claude.exe");
        if !claude.exists() {
            let system_root = std::env::var_os("SystemRoot").unwrap();
            std::fs::copy(
                std::path::Path::new(&system_root)
                    .join("System32")
                    .join("sort.exe"),
                &claude,
            )
            .unwrap();
        }
        format!("\"{}\"\r\n", claude.display()).into_bytes()
    }

    #[cfg(windows)]
    fn fake_agent_exit_keys() -> Vec<u8> {
        b"\x1a\r".to_vec()
    }

    #[cfg(unix)]
    fn fake_agent_command(_bin: &std::path::Path) -> Vec<u8> {
        b"bash -c 'exec -a claude bash -c \"for _ in 1 2 3; do echo tick; sleep 1; done\"'\r"
            .to_vec()
    }

    #[cfg(unix)]
    fn fake_agent_exit_keys() -> Vec<u8> {
        b"q\r".to_vec()
    }

    fn current_observation(host: &SessionHost, session: &SessionId) -> Option<RuntimeObservation> {
        host.inspect(session)
            .unwrap()
            .manifest
            .runtime
            .and_then(|runtime| runtime.current_observation)
    }

    fn wait_for<T>(label: &str, mut probe: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + RELEASE_DEADLINE;
        loop {
            if let Some(found) = probe() {
                return found;
            }
            assert!(
                Instant::now() < until,
                "{label}: timed out after {RELEASE_DEADLINE:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn release_latency(host: &SessionHost, session: &SessionId, bin: &std::path::Path) -> Duration {
        host.input(
            session,
            Some(SessionGeneration::FIRST),
            fake_agent_command(bin),
        )
        .unwrap();
        let observed = wait_for("observed", || current_observation(host, session));
        assert_eq!(observed.id, "com.anthropic.claude-code");
        let agent = ProcessIdentity::capture(observed.pid);
        host.input(
            session,
            Some(SessionGeneration::FIRST),
            fake_agent_exit_keys(),
        )
        .unwrap();
        let exited_at = wait_for("exited", || {
            (agent.verify() == crate::process::ProcessVerdict::Gone).then(Instant::now)
        });
        let released_at = wait_for("released", || {
            current_observation(host, session)
                .is_none()
                .then(Instant::now)
        });
        released_at.saturating_duration_since(exited_at)
    }

    #[cfg(windows)]
    fn write_the_silent_launch(folder: &std::path::Path) {
        fake_agent_command(folder);
        std::fs::write(
            folder.join("silent.cmd"),
            "@echo off\r\ntitle silent-launch-%1\r\n:wait\r\nif not exist go goto wait\r\n\"%~dp0claude.exe\" >NUL\r\n",
        )
        .unwrap();
    }

    #[cfg(windows)]
    fn silent_launch_command(generation: SessionGeneration) -> Vec<u8> {
        format!("cmd /D /C .\\silent.cmd {generation}\r\n").into_bytes()
    }

    #[cfg(unix)]
    fn write_the_silent_launch(folder: &std::path::Path) {
        std::fs::write(
            folder.join("gate"),
            "printf '\\033]0;silent-launch-%s\\007' \"$1\"\nuntil [ -e go ]; do sleep 0.05; done\n",
        )
        .unwrap();
        std::fs::write(folder.join("agent"), "while :; do sleep 1; done\n").unwrap();
    }

    #[cfg(unix)]
    fn silent_launch_command(generation: SessionGeneration) -> Vec<u8> {
        format!("bash gate {generation} && bash -c 'exec -a claude bash agent'\r").into_bytes()
    }

    fn a_silent_program_is_seen_without_a_timed_read(
        host: &Arc<SessionHost>,
        session: &SessionId,
        generation: SessionGeneration,
        gate: &std::path::Path,
    ) {
        let mut trackers = BTreeMap::new();
        let key = (session.clone(), generation);
        host.input(session, Some(generation), silent_launch_command(generation))
            .unwrap();
        wait_for("the script running", || {
            scan_once(host, &mut trackers);
            let title = host.inspect(session).unwrap().manifest.title?;
            title
                .contains(&format!("silent-launch-{generation}"))
                .then_some(())
        });
        let mut scans_left_alone = 0;
        let signals = wait_for("a pane left alone", || {
            scan_once(host, &mut trackers);
            let tracker = trackers.get_mut(&key)?;
            tracker.late_facts_reads = LATE_FACTS_READS;
            let next_read = tracker.wait_before_the_next_facts_read(FACTS_REFRESH);
            scans_left_alone = next_read.map_or(scans_left_alone + 1, |_| 0);
            (scans_left_alone > 500).then_some(tracker.terminal_signals)
        });
        assert_eq!(current_observation(host, session), None);

        std::fs::write(gate, b"").unwrap();
        let observed = wait_for("the silent program", || {
            scan_once(host, &mut trackers);
            current_observation(host, session)
        });

        assert_eq!(observed.id, "com.anthropic.claude-code");
        let tracker = &trackers[&key];
        assert_eq!(
            (tracker.late_facts_reads, tracker.terminal_signals),
            (LATE_FACTS_READS, signals),
            "neither a late read nor terminal activity found the program"
        );
    }

    #[test]
    fn a_silent_program_is_seen_once_every_timed_read_is_spent_in_a_new_pane_and_in_a_restarted_one()
     {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let gate = folder.path().join("go");
        write_the_silent_launch(folder.path());
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("silent-program"),
            crate::HostTimings {
                viewport_scan_interval: Duration::from_secs(3600),
                tail_release_grace: Duration::from_secs(3600),
                ..crate::HostTimings::default()
            },
        )
        .unwrap();
        let session = host
            .create(crate::host::CreateSession {
                cwd: Some(folder.path().display().to_string()),
                ..prompt_marking_shell()
            })
            .unwrap()
            .manifest
            .session;
        a_silent_program_is_seen_without_a_timed_read(
            &host,
            &session,
            SessionGeneration::FIRST,
            &gate,
        );

        host.stop(&session, None).unwrap();
        std::fs::remove_file(&gate).unwrap();
        let generation = host.restart(&session, None).unwrap().manifest.generation;
        assert_ne!(generation, SessionGeneration::FIRST);
        a_silent_program_is_seen_without_a_timed_read(&host, &session, generation, &gate);
        host.stop(&session, None).unwrap();
    }

    #[test]
    fn an_agent_that_exits_is_released_as_soon_as_the_shell_prompt_returns() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("foreground-release"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let session = host
            .create(prompt_marking_shell())
            .unwrap()
            .manifest
            .session;
        host.input(
            &session,
            Some(SessionGeneration::FIRST),
            prompt_marking_command(),
        )
        .unwrap();

        let latencies: Vec<Duration> = (0..RELEASE_CYCLES)
            .map(|_| release_latency(&host, &session, bin.path()))
            .collect();
        eprintln!("agent exit to foreground release: {latencies:?}");

        host.stop(&session, None).unwrap();
        assert_eq!(
            latencies.len(),
            RELEASE_CYCLES,
            "every exit was released within the outcome deadline"
        );
    }

    const PROGRAM_TITLE: &str = "pf-program-title";

    #[cfg(windows)]
    fn titling_program_command() -> Vec<u8> {
        format!(
            "powershell -NoProfile -NonInteractive -Command \"$Host.UI.RawUI.WindowTitle='{PROGRAM_TITLE}'; Start-Sleep -Seconds 600\"\r\n"
        )
        .into_bytes()
    }

    #[cfg(unix)]
    fn titling_program_command() -> Vec<u8> {
        format!("sh -c 'printf \"\\033]0;{PROGRAM_TITLE}\\007\"; sleep 600'\r").into_bytes()
    }

    #[test]
    fn a_scan_read_before_a_title_never_replaces_the_owner_that_title_published() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("title-owner-race"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let session = host
            .create(prompt_marking_shell())
            .unwrap()
            .manifest
            .session;
        let target = host
            .live_scan_targets()
            .into_iter()
            .find(|target| target.session == session)
            .unwrap();
        let read_before_the_title = ScanRead {
            output_end: target.runtime.stream().end_offset(),
            resets: target.runtime.resets(),
            at: Instant::now(),
        };
        let scan_before_the_title = target.runtime.viewport_scan(VIEWPORT_SCAN_BUDGET).unwrap();

        host.input(
            &session,
            Some(SessionGeneration::FIRST),
            titling_program_command(),
        )
        .unwrap();
        let published = |host: &SessionHost| {
            host.agent_snapshot()
                .into_iter()
                .find(|entry| entry.session == session)
                .filter(|entry| {
                    entry
                        .title
                        .as_deref()
                        .is_some_and(|title| title.ends_with(PROGRAM_TITLE))
                })
        };
        let titled = wait_for("the program's title", || published(&host));
        let program = titled.facts.title_owner.clone();
        assert!(program.is_some(), "the title names the program that set it");
        assert_ne!(
            program, scan_before_the_title.title_owner,
            "the scan read before the title names another owner"
        );

        let mut trackers = BTreeMap::new();
        publish_scan(
            &host,
            &mut trackers,
            &target,
            (session.clone(), SessionGeneration::FIRST),
            scan_before_the_title,
            read_before_the_title,
        );

        let entry = published(&host).expect("the title is still the program's");
        assert_eq!(
            entry.facts.title_owner, program,
            "the earlier scan leaves the title with the program that set it"
        );
        host.stop(&session, None).unwrap();
    }
}
