use std::time::{Duration, Instant};

use paneflow_api::methods::program_records::{
    ProgramRecordChanged, ProgramRecordRemoved, ProgramStatusRecord, RecordChangeReason,
    RecordNews, RecordRemovalReason,
};
#[cfg(any(windows, test))]
use paneflow_peer::{Lifetime, ParentLink};
use paneflow_terminal_ghostty::program_status::{
    ProgramStatusRecord as HeldRecord, RecordChange, RemovalCause,
};

use crate::process::ProcessIdentity;
use crate::program_status::without_format_characters;
use crate::wrapped_command::Foreground;

pub use paneflow_api::methods::facts::{ForegroundProcess, PaneFacts, ProcessRef, ProgramRecord};

pub const OWNER_READ_REUSE: Duration = Duration::from_millis(100);
pub const LEADER_REREAD_FLOOR: Duration = Duration::from_millis(20);

pub fn described(owner: &ProcessRef) -> ForegroundProcess {
    ForegroundProcess {
        pid: owner.pid,
        name: owner.name.clone(),
        argv0: crate::process::process_argv(owner.pid)
            .and_then(|argv| crate::process_info::name_without_arguments(argv.first()?)),
        cwd: crate::owner_facts::cwd(owner.pid),
    }
}

fn record_of(record: &HeldRecord) -> ProgramRecord {
    let declared = crate::program_status::declared_by(
        record.report(),
        crate::program_status::ReportCounts::default(),
    );
    ProgramRecord {
        id: record.report().id.clone(),
        state: declared.state,
        kind: declared.kind,
        progress: declared.progress,
        app: declared.app,
        title: declared.title,
        message: declared.message,
        updated_at_ms: record.updated_at_ms(),
        owner_pid: record.owner_pid(),
    }
}

pub(crate) fn news_of(change: RecordChange, owner: Option<&ProcessRef>) -> RecordNews {
    match change {
        RecordChange::Removed { ids, cause } => RecordNews::Removed(ProgramRecordRemoved {
            ids,
            reason: match cause {
                RemovalCause::Clear => RecordRemovalReason::Clear,
                RemovalCause::ChildExited => RecordRemovalReason::ChildExited,
                RemovalCause::Reset => RecordRemovalReason::Reset,
                RemovalCause::Prompt => RecordRemovalReason::Prompt,
                RemovalCause::Foreground => RecordRemovalReason::Foreground,
                RemovalCause::Evicted => RecordRemovalReason::Evicted,
            },
        }),
        RecordChange::Reported {
            record,
            effective_app,
        } => {
            let shown = record_of(&record);
            let owner = shown.owner_pid.map(|pid| ProcessRef {
                pid,
                name: owner
                    .filter(|owner| owner.pid == pid)
                    .map(|owner| crate::program_status::one_line(&owner.name).unwrap_or_default())
                    .unwrap_or_default(),
            });
            RecordNews::Changed(Box::new(ProgramRecordChanged {
                id: shown.id.clone(),
                record: ProgramStatusRecord {
                    id: shown.id,
                    state: shown.state,
                    kind: shown.kind,
                    progress: shown.progress,
                    app: shown.app,
                    effective_app,
                    title: without_format_characters(&shown.title),
                    message: without_format_characters(&shown.message),
                    updated_at_ms: shown.updated_at_ms,
                    generation: record.generation(),
                    owner,
                },
                reason: RecordChangeReason::Report,
            }))
        }
    }
}

pub fn records_of<'a>(records: impl IntoIterator<Item = &'a HeldRecord>) -> Vec<ProgramRecord> {
    let mut records: Vec<ProgramRecord> = records.into_iter().map(record_of).collect();
    records.sort_by(|left, right| left.id.cmp(&right.id));
    records
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundKey {
    ProcessGroup(i32),
    PaneProcesses { started: u32, running: u32 },
    Unknown,
}

#[derive(Debug)]
struct OwnerRead {
    read_at: Instant,
    key: ForegroundKey,
    owner: Option<Foreground>,
    command_started_at: Option<u64>,
}

impl OwnerRead {
    fn still_runs(&self) -> bool {
        let Some(owner) = &self.owner else {
            return true;
        };
        let pid = owner.command().pid;
        if !owner
            .processes()
            .all(still_runs_the_program_it_was_named_after)
        {
            return false;
        }
        match self.command_started_at {
            None => cfg!(windows),
            started_at => {
                crate::process::process_start_time(pid) == started_at
                    && crate::process::process_is_running(pid) != Some(false)
            }
        }
    }
}

#[cfg(unix)]
fn still_runs_the_program_it_was_named_after(process: &ProcessRef) -> bool {
    crate::runtime_observer::process_stamp(process.pid)
        .is_some_and(|(_, name)| name == process.name)
}

#[cfg(windows)]
const fn still_runs_the_program_it_was_named_after(_process: &ProcessRef) -> bool {
    true
}

#[derive(Debug, Default)]
pub struct OwnerReader {
    last: Option<OwnerRead>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerCause {
    Arrival,
    Scan,
}

impl OwnerReader {
    pub fn read(
        &mut self,
        session_leader: ProcessIdentity,
        key: ForegroundKey,
        cause: OwnerCause,
    ) -> Option<Foreground> {
        self.read_with(session_leader, key, cause, |leader, group, fresh| {
            platform::foreground_owner(leader, group, fresh).map(Foreground::of)
        })
    }

    fn read_with(
        &mut self,
        session_leader: ProcessIdentity,
        key: ForegroundKey,
        cause: OwnerCause,
        mut foreground_owner: impl FnMut(ProcessIdentity, Option<i32>, bool) -> Option<Foreground>,
    ) -> Option<Foreground> {
        let by_group = matches!(key, ForegroundKey::ProcessGroup(_));
        let names_a_program = |owner: &Option<Foreground>| {
            owner.as_ref().is_some_and(|owner| {
                !owner.may_start_another() && (by_group || owner.leader.pid != session_leader.pid)
            })
        };
        let rereads_the_leader = cause == OwnerCause::Arrival;
        let floor = if by_group {
            Duration::ZERO
        } else {
            LEADER_REREAD_FLOOR
        };
        if let Some(last) = &self.last
            && last.key == key
        {
            let age = last.read_at.elapsed();
            let reusable = age < OWNER_READ_REUSE
                && (!rereads_the_leader || names_a_program(&last.owner) || age < floor);
            if reusable && last.still_runs() {
                return last.owner.clone();
            }
        }
        let group = match key {
            ForegroundKey::ProcessGroup(group) => Some(group),
            _ => None,
        };
        let key_moved = self.last.as_ref().is_some_and(|last| last.key != key);
        let fresh = key_moved && matches!(key, ForegroundKey::PaneProcesses { .. });
        let mut owner = foreground_owner(session_leader, group, fresh);
        if !fresh && !by_group && rereads_the_leader && !names_a_program(&owner) {
            owner = foreground_owner(session_leader, group, true);
        }
        self.last = Some(OwnerRead {
            read_at: Instant::now(),
            key,
            command_started_at: owner
                .as_ref()
                .and_then(|owner| crate::process::process_start_time(owner.command().pid)),
            owner: owner.clone(),
        });
        owner
    }
}

pub fn children_of(pid: u32) -> Vec<ProcessRef> {
    platform::children_of(pid)
}

#[cfg(unix)]
mod platform {
    use super::{ProcessIdentity, ProcessRef};

    pub(super) fn children_of(pid: u32) -> Vec<ProcessRef> {
        crate::runtime_observer::process_children(pid)
            .into_iter()
            .filter_map(|pid| {
                let (_, name) = crate::runtime_observer::process_stamp(pid)?;
                Some(ProcessRef { pid, name })
            })
            .collect()
    }

    pub(super) fn foreground_owner(
        _session_leader: ProcessIdentity,
        foreground_process_group: Option<i32>,
        _fresh: bool,
    ) -> Option<ProcessRef> {
        let pid = u32::try_from(foreground_process_group?)
            .ok()
            .filter(|group| *group > 1)?;
        let (_, name) = crate::runtime_observer::process_stamp(pid)?;
        Some(ProcessRef { pid, name })
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Instant;

    use super::{ListedProcess, OWNER_READ_REUSE, ProcessIdentity, ProcessRef};
    use crate::process::WindowsProcessEntry;

    pub(super) fn children_of(pid: u32) -> Vec<ProcessRef> {
        let entries = recent_entries(false).unwrap_or_default();
        let Some(parent) = entries.iter().find(|entry| entry.pid == pid) else {
            return Vec::new();
        };
        super::children_in(&entries, parent)
            .map(|child| ProcessRef {
                pid: child.pid,
                name: child.name.clone(),
            })
            .collect()
    }

    pub(super) fn foreground_owner(
        session_leader: ProcessIdentity,
        _foreground_process_group: Option<i32>,
        fresh: bool,
    ) -> Option<ProcessRef> {
        let entries = recent_entries(fresh)?;
        super::job_leader(session_leader, &entries)
    }

    fn recent_entries(fresh: bool) -> Option<Arc<Vec<ListedProcess>>> {
        static RECENT: Mutex<Option<(Instant, Arc<Vec<ListedProcess>>)>> = Mutex::new(None);
        let mut recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
        if !fresh
            && let Some((taken_at, entries)) = recent.as_ref()
            && taken_at.elapsed() < OWNER_READ_REUSE
        {
            return Some(Arc::clone(entries));
        }
        let entries: Vec<ListedProcess> = crate::process::windows_process_entries_named()
            .ok()?
            .into_iter()
            .map(|entry: WindowsProcessEntry| ListedProcess {
                pid: entry.pid,
                parent_pid: entry.parent_pid,
                started_at: entry.started_at,
                name: entry.name,
            })
            .collect();
        let entries = Arc::new(entries);
        *recent = Some((Instant::now(), Arc::clone(&entries)));
        Some(entries)
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::{ProcessIdentity, ProcessRef};

    pub(super) fn children_of(_pid: u32) -> Vec<ProcessRef> {
        Vec::new()
    }

    pub(super) fn foreground_owner(
        _session_leader: ProcessIdentity,
        _foreground_process_group: Option<i32>,
        _fresh: bool,
    ) -> Option<ProcessRef> {
        None
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone)]
struct ListedProcess {
    pid: u32,
    parent_pid: u32,
    started_at: Option<u64>,
    name: String,
}

#[cfg(any(windows, test))]
impl ListedProcess {
    fn is_child_of(&self, parent: &Self) -> bool {
        ParentLink {
            pid: self.pid,
            parent_pid: self.parent_pid,
            started_at: self.started_at,
        }
        .is_child_of(Lifetime::running(parent.pid, parent.started_at))
    }
}

#[cfg(any(windows, test))]
const CONSOLE_HOSTS: [&str; 2] = ["conhost.exe", "openconsole.exe"];

#[cfg(any(windows, test))]
const MAX_DESCENDANT_DEPTH: usize = 64;

#[cfg(any(windows, test))]
const LAUNCHERS: [&str; 2] = ["paneflow-resume", "paneflow-shim"];

#[cfg(any(windows, test))]
fn hands_its_job_on(name: &str) -> bool {
    let style = paneflow_program_resume::rules::PathStyle::Windows;
    paneflow_program_resume::rules::is_shell(name, style)
        || LAUNCHERS.contains(&style.program_name(name, None).to_ascii_lowercase().as_str())
}

#[cfg(any(windows, test))]
fn children_in<'a>(
    entries: &'a [ListedProcess],
    parent: &'a ListedProcess,
) -> impl Iterator<Item = &'a ListedProcess> {
    entries
        .iter()
        .filter(move |entry| entry.is_child_of(parent))
        .filter(|entry| !CONSOLE_HOSTS.contains(&entry.name.to_ascii_lowercase().as_str()))
}

#[cfg(any(windows, test))]
fn job_leader(root: ProcessIdentity, entries: &[ListedProcess]) -> Option<ProcessRef> {
    let mut current = entries
        .iter()
        .find(|entry| entry.pid == root.pid && entry.started_at == root.started_at)?;
    for _ in 0..MAX_DESCENDANT_DEPTH {
        if !hands_its_job_on(&current.name) {
            break;
        }
        let Some(newest) = children_in(entries, current).max_by_key(|child| child.started_at)
        else {
            break;
        };
        current = newest;
    }
    Some(ProcessRef {
        pid: current.pid,
        name: current.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_terminal_ghostty::program_status::ProgramStatusRecords;
    use paneflow_terminal_ghostty::{ProgramStatusReport, ProgramStatusState};

    fn entry(pid: u32, parent_pid: u32, name: &str) -> ListedProcess {
        ListedProcess {
            pid,
            parent_pid,
            started_at: Some(u64::from(pid) * 10),
            name: name.to_string(),
        }
    }

    fn leader(pid: u32) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            started_at: Some(u64::from(pid) * 10),
        }
    }

    #[test]
    fn the_windows_foreground_is_the_shells_newest_program_and_not_that_programs_children() {
        let entries = [
            entry(10, 1, "pwsh.exe"),
            entry(11, 10, "conhost.exe"),
            entry(12, 10, "git.exe"),
            entry(13, 10, "node.exe"),
            entry(14, 13, "bash.exe"),
            entry(15, 99, "other.exe"),
        ];
        let owner = job_leader(leader(10), &entries);

        assert_eq!(
            owner,
            Some(ProcessRef {
                pid: 13,
                name: "node.exe".to_string()
            })
        );
    }

    #[test]
    fn shells_and_paneflow_launchers_hand_the_foreground_on_to_the_program_they_run() {
        let entries = [
            entry(10, 1, "pwsh.exe"),
            entry(11, 10, "cmd.exe"),
            entry(12, 11, "paneflow-resume.exe"),
            entry(13, 12, "claude.exe"),
            entry(14, 13, "bash.exe"),
        ];
        let owner = job_leader(leader(10), &entries);

        assert_eq!(
            owner.map(|owner| owner.name),
            Some("claude.exe".to_string())
        );
    }

    #[test]
    fn a_pane_that_runs_a_program_directly_keeps_it_as_the_foreground() {
        let entries = [entry(10, 1, "claude.exe"), entry(11, 10, "bash.exe")];
        let owner = job_leader(leader(10), &entries);

        assert_eq!(owner.map(|owner| owner.pid), Some(10));
    }

    #[test]
    fn a_process_older_than_the_shell_or_of_unknown_age_never_takes_its_foreground() {
        for foreign_start in [Some(1), None] {
            let foreign = ListedProcess {
                started_at: foreign_start,
                ..entry(5, 10, "wininit.exe")
            };
            let alone = [entry(10, 1, "pwsh.exe"), foreign.clone()];
            let owner = job_leader(leader(10), &alone);
            assert_eq!(owner.map(|owner| owner.name), Some("pwsh.exe".to_string()));

            let beside = [entry(10, 1, "pwsh.exe"), foreign, entry(12, 10, "git.exe")];
            let owner = job_leader(leader(10), &beside);
            assert_eq!(owner.map(|owner| owner.name), Some("git.exe".to_string()));
        }
    }

    #[test]
    fn a_program_that_starts_in_the_same_clock_tick_as_its_shell_is_its_child() {
        let entries = [
            entry(10, 1, "pwsh.exe"),
            ListedProcess {
                started_at: Some(100),
                ..entry(12, 10, "git.exe")
            },
        ];
        let owner = job_leader(leader(10), &entries);
        assert_eq!(owner.map(|owner| owner.pid), Some(12));
    }

    #[test]
    fn a_session_leader_missing_from_the_listing_has_no_foreground() {
        let entries = [entry(10, 1, "pwsh.exe")];

        assert_eq!(job_leader(leader(3), &entries), None);
        let recycled = ProcessIdentity {
            started_at: Some(99),
            ..leader(10)
        };
        assert_eq!(job_leader(recycled, &entries), None);
    }

    fn counting_reader(
        reads: &std::cell::RefCell<Vec<bool>>,
        owner: u32,
    ) -> impl FnMut(ProcessIdentity, Option<i32>, bool) -> Option<Foreground> + '_ {
        move |_, _, fresh| {
            reads.borrow_mut().push(fresh);
            Some(Foreground::of(ProcessRef {
                pid: owner,
                name: "pwsh.exe".to_string(),
            }))
        }
    }

    #[test]
    fn a_scan_of_an_idle_shell_reads_the_shared_listing_once_and_never_forces_a_fresh_one() {
        let reads = std::cell::RefCell::new(Vec::new());
        let key = ForegroundKey::PaneProcesses {
            started: 1,
            running: 1,
        };
        let mut reader = OwnerReader::default();

        let owner = reader.read_with(
            leader(10),
            key,
            OwnerCause::Scan,
            counting_reader(&reads, 10),
        );

        assert_eq!(owner.map(|owner| owner.leader.pid), Some(10));
        assert_eq!(*reads.borrow(), [false]);
    }

    #[test]
    fn a_title_arriving_on_an_idle_shell_reads_a_fresh_listing_to_find_a_starting_program() {
        let reads = std::cell::RefCell::new(Vec::new());
        let key = ForegroundKey::PaneProcesses {
            started: 1,
            running: 1,
        };
        let mut reader = OwnerReader::default();

        reader.read_with(
            leader(10),
            key,
            OwnerCause::Arrival,
            counting_reader(&reads, 10),
        );

        assert_eq!(*reads.borrow(), [false, true]);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_becomes_another_program_is_never_read_under_its_old_name() {
        use std::io::Write as _;
        use std::os::unix::process::CommandExt as _;

        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "read go; exec cat"])
            .stdin(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let shell = ProcessIdentity::capture(pid);
        let key = ForegroundKey::ProcessGroup(pid as i32);
        let name = || crate::runtime_observer::process_stamp(pid).map(|(_, name)| name);
        let mut reader = OwnerReader::default();
        let before = reader.read(shell, key, OwnerCause::Scan).unwrap();
        assert_ne!(before.leader.name, "cat");

        child.stdin.as_mut().unwrap().write_all(b"go\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while name().as_deref() != Some("cat") {
            assert!(Instant::now() < deadline, "the shell never became cat");
            std::thread::sleep(Duration::from_millis(5));
        }
        reader.last.as_mut().unwrap().read_at = Instant::now();
        let after = reader.read(shell, key, OwnerCause::Scan).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();

        assert_eq!(after.leader.name, "cat");
    }

    fn report(id: &str, state: ProgramStatusState) -> ProgramStatusReport {
        ProgramStatusReport {
            state,
            kind: None,
            progress: Some(30),
            id: id.to_string(),
            app: "cargo".to_string(),
            title: "Build".to_string(),
            message: "compiling".to_string(),
        }
    }

    #[test]
    fn every_record_is_published_with_its_fields_its_time_and_its_owner() {
        let mut store = ProgramStatusRecords::default();
        store.apply_at(report("build/test", ProgramStatusState::Blocked), 2_000);
        store.apply_at(report("", ProgramStatusState::Working), 1_000);
        store.stamp_owner(Some(77));

        let records = records_of(store.records());

        assert_eq!(
            records
                .iter()
                .map(|record| record.id.as_str())
                .collect::<Vec<_>>(),
            ["", "build/test"]
        );
        let blocked = &records[1];
        assert_eq!(blocked.state, "blocked");
        assert_eq!(blocked.progress, Some(30));
        assert_eq!(blocked.app, "cargo");
        assert_eq!(blocked.title, "Build");
        assert_eq!(blocked.message, "compiling");
        assert_eq!(blocked.updated_at_ms, 2_000);
        assert_eq!(blocked.owner_pid, Some(77));
        let wire = serde_json::to_value(blocked).expect("record serializes");
        assert_eq!(wire["msg"], "compiling");
    }

    #[test]
    fn releasing_in_progress_facts_keeps_idle_done_and_error() {
        let mut store = ProgramStatusRecords::default();
        for (id, state) in [
            ("a", ProgramStatusState::Idle),
            ("b", ProgramStatusState::Working),
            ("c", ProgramStatusState::Done),
            ("d", ProgramStatusState::Blocked),
            ("e", ProgramStatusState::Error),
        ] {
            store.apply(report(id, state));
        }
        let mut facts = PaneFacts {
            program_records: records_of(store.records()),
            ..PaneFacts::default()
        };

        facts.release_in_progress();

        assert_eq!(
            facts
                .program_records
                .iter()
                .map(|record| record.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "c", "e"]
        );
    }
}
