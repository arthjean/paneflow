use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use paneflow_peer::LineageReader as _;
use paneflow_program_resume::rules::{Fact, OwnerFacts, ParentKind, ParentProgram, PathStyle};
use paneflow_program_resume::{
    Action, Admission, CwdSource, IgnoreReason, Outcome, ProcessStamp, RecordCwd, RecordStore,
    Report, SandboxStamp, Token,
};

use crate::owner_watch::ExitSignal;

pub const TOKEN_ENV: &str = "OSC7577_TOKEN";
pub const MAX_STORE_BYTES: usize = 24 * 1024;
pub const OWNER_WATCH_STACK_BYTES: usize = 128 * 1024;
const TOKEN_ENTROPY_BYTES: usize = 32;
const OWNER_POLL: Duration = Duration::from_secs(1);
pub const HELPER_DIR_ENV: &str = "PANEFLOW_BIN_DIR";

#[derive(Clone)]
pub struct PaneToken(Token);

impl PaneToken {
    pub fn generate() -> Option<Self> {
        let mut entropy = [0u8; TOKEN_ENTROPY_BYTES];
        if let Err(error) = getrandom::fill(&mut entropy) {
            log::warn!(
                "paneflow-host: the pane gets no {TOKEN_ENV}: the random source failed ({error})"
            );
            return None;
        }
        Token::new(URL_SAFE_NO_PAD.encode(entropy)).ok().map(Self)
    }

    pub fn token(&self) -> &Token {
        &self.0
    }

    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl PartialEq for PaneToken {
    fn eq(&self, other: &Self) -> bool {
        self.0.expose() == other.0.expose()
    }
}

impl Eq for PaneToken {}

impl fmt::Debug for PaneToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PaneToken(<redacted>)")
    }
}

pub fn is_token_env_key(key: &str) -> bool {
    key.eq_ignore_ascii_case(TOKEN_ENV)
}

pub fn without_token_entries(wslenv: &str) -> String {
    wslenv
        .split(':')
        .filter(|entry| {
            let name = entry.split_once('/').map_or(*entry, |(name, _)| name);
            !entry.is_empty() && !is_token_env_key(name)
        })
        .collect::<Vec<_>>()
        .join(":")
}

pub fn is_root_uid(uid: u32) -> bool {
    uid == 0
}

pub fn token_allowed(elevated: bool, accept_elevated: bool) -> bool {
    !elevated || accept_elevated
}

#[cfg(unix)]
pub fn host_is_elevated() -> bool {
    is_root_uid(unsafe { libc::geteuid() })
}

#[cfg(windows)]
pub fn host_is_elevated() -> bool {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        log::warn!(
            "paneflow-host: the process token cannot be read; treating the host as elevated"
        );
        return true;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut written = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut written,
        )
    };
    ok == 0 || elevation.TokenIsElevated != 0
}

#[cfg(not(any(unix, windows)))]
pub fn host_is_elevated() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct PaneOrigin {
    pub leader: ProcessStamp,
    pub process_session: Option<u32>,
    pub spawn_cwd: String,
    pub sandbox: Option<SandboxStamp>,
    pub helper_dir: Option<String>,
    #[cfg(windows)]
    pub job: Option<std::sync::Arc<paneflow_peer::PaneJob>>,
}

impl PartialEq for PaneOrigin {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(windows)]
        let same_job = match (&self.job, &other.job) {
            (Some(left), Some(right)) => std::sync::Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        };
        #[cfg(not(windows))]
        let same_job = true;
        same_job
            && self.leader == other.leader
            && self.process_session == other.process_session
            && self.spawn_cwd == other.spawn_cwd
            && self.sandbox == other.sandbox
            && self.helper_dir == other.helper_dir
    }
}

impl Eq for PaneOrigin {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportSequence {
    pub content: Vec<u8>,
    pub truncated: bool,
    pub origin: PaneOrigin,
}

pub fn is_report_content(content: &[u8]) -> bool {
    paneflow_program_resume::sequence_body(content).is_some()
}

pub fn classify(sequence: &ReportSequence, token: &PaneToken, store: &RecordStore) -> Outcome {
    let Some(body) = paneflow_program_resume::sequence_body(&sequence.content) else {
        return Outcome::Ignored(IgnoreReason::NoMac);
    };
    if sequence.truncated {
        return Outcome::Ignored(IgnoreReason::TooLong);
    }
    paneflow_program_resume::classify(
        body,
        token.token(),
        crate::manifest::now_ms() / 1000,
        store.replay_guard(),
    )
}

pub fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Accepted(report) => match report.action {
            Action::Argv(ref argv) => format!(
                "accepted a command of {} element(s) from pid {}",
                argv.len(),
                report.pid
            ),
            Action::Clear => format!("accepted a clear from pid {}", report.pid),
        },
        Outcome::Rejected { owner, reason } => match owner {
            Some(pid) => format!("rejected a report of pid {pid} ({reason:?})"),
            None => format!("rejected a report without a readable pid ({reason:?})"),
        },
        Outcome::Ignored(reason) => format!("ignored a report ({reason:?})"),
    }
}

pub fn admit(report: &Report, origin: &PaneOrigin) -> Option<Admission> {
    admit_pid(report.pid, origin)
}

pub fn admit_pid(pid: u32, origin: &PaneOrigin) -> Option<Admission> {
    let report = Report {
        pid,
        time: 0,
        action: Action::Clear,
        cwd: None,
    };
    let started_at = paneflow_peer::process_start_time(report.pid)?;
    if !runs_as_this_user(report.pid) {
        log::debug!(
            "paneflow-host: OSC 7577 owner {} runs as another user",
            report.pid
        );
        return None;
    }
    if !belongs_to_pane(report.pid, started_at, origin) {
        log::debug!(
            "paneflow-host: OSC 7577 owner {} is not a process of the pane",
            report.pid
        );
        return None;
    }
    if paneflow_peer::process_start_time(report.pid) != Some(started_at) {
        return None;
    }
    let first_process = report.pid == origin.leader.pid && started_at == origin.leader.started_at;
    let (ancestors, parents, parent_programs) = if first_process {
        (Vec::new(), Fact::Known(Vec::new()), Vec::new())
    } else {
        ancestors_of(report.pid, started_at, origin)
    };
    let (mut facts, user) = owner_facts_of(report.pid, started_at, parents);
    if facts.parents.known().is_some() {
        facts.parent_programs = parent_programs;
    }
    let fallback_cwd = match facts.cwd.known() {
        Some(path) => RecordCwd {
            path: path.clone(),
            source: CwdSource::Owner,
        },
        None => RecordCwd {
            path: origin.spawn_cwd.clone(),
            source: CwdSource::Spawn,
        },
    };
    Some(Admission {
        started_at,
        ancestors,
        first_process,
        fallback_cwd,
        sandbox: origin.sandbox.clone(),
        facts,
        user,
    })
}

pub fn owner_facts_of(
    pid: u32,
    started_at: u64,
    parents: Fact<Vec<ParentKind>>,
) -> (OwnerFacts, Fact<String>) {
    let facts = crate::owner_facts::read(pid, parents);
    let user = crate::owner_facts::user(pid);
    if paneflow_peer::process_start_time(pid) == Some(started_at) {
        (facts, user)
    } else {
        log::debug!("paneflow-host: OSC 7577 owner {pid} ended while its facts were read");
        (OwnerFacts::default(), Fact::Unreadable)
    }
}

pub fn sandbox_stamp(plan: &crate::sandbox::SandboxPlan) -> SandboxStamp {
    SandboxStamp {
        root: plan.cwd.display().to_string(),
        unix_scope: plan.scope_pathname_unix,
    }
}

pub fn accepted_owner(outcome: &Outcome, admission: Option<&Admission>) -> Option<ProcessStamp> {
    match (outcome, admission) {
        (Outcome::Accepted(report), Some(admission))
            if matches!(report.action, Action::Argv(_)) =>
        {
            Some(ProcessStamp {
                pid: report.pid,
                started_at: admission.started_at,
            })
        }
        _ => None,
    }
}

pub fn store_bytes_in_manifest(store: &RecordStore) -> usize {
    serde_json::to_vec_pretty(&serde_json::json!({ "program_resume": store }))
        .map_or(usize::MAX, |bytes| bytes.len())
}

pub fn fit_store_budget(store: &mut RecordStore) -> Vec<String> {
    let mut notices = Vec::new();
    while store_bytes_in_manifest(store) > MAX_STORE_BYTES {
        let Some((oldest, notice)) = store
            .records()
            .iter()
            .min_by_key(|record| record.revision)
            .map(|record| (record.id, eviction_notice(&record.argv)))
        else {
            break;
        };
        if !store.discard(oldest) {
            break;
        }
        log::warn!("{notice}");
        notices.push(notice);
    }
    notices
}

pub fn eviction_notice(argv: &[String]) -> String {
    let program = argv
        .first()
        .map_or("", |program| PathStyle::host().file_name(program));
    format!(
        "paneflow-host: OSC 7577 record of {program} evicted: the session's records passed {MAX_STORE_BYTES} bytes"
    )
}

pub fn unreadable_start_time_notice(pid: u32) -> String {
    format!(
        "paneflow-host: the start time of pane process {pid} cannot be read; its OSC 7577 reports are dropped"
    )
}

fn ancestors_of(
    pid: u32,
    started_at: u64,
    origin: &PaneOrigin,
) -> (
    Vec<ProcessStamp>,
    Fact<Vec<ParentKind>>,
    Vec<Fact<ParentProgram>>,
) {
    let stamp = paneflow_peer::LeaderStamp {
        pid: origin.leader.pid,
        started_at: origin.leader.started_at,
    };
    match paneflow_peer::LiveLineage.lineage(pid, started_at, stamp) {
        paneflow_peer::Lineage::ToLeader(chain) => {
            let parents = &chain[1.min(chain.len())..];
            (
                parents
                    .iter()
                    .map(|ancestor| ProcessStamp {
                        pid: ancestor.pid,
                        started_at: ancestor.started_at,
                    })
                    .collect(),
                Fact::Known(crate::owner_facts::parents_of(
                    parents,
                    origin.helper_dir.as_deref(),
                )),
                crate::owner_facts::parent_programs_of(parents),
            )
        }
        paneflow_peer::Lineage::Broken { reason } => {
            log::debug!("paneflow-host: the parents of OSC 7577 owner {pid} are unknown: {reason}");
            (Vec::new(), Fact::Unreadable, Vec::new())
        }
    }
}

#[cfg(unix)]
fn belongs_to_pane(pid: u32, _started_at: u64, origin: &PaneOrigin) -> bool {
    let pane_session = origin.process_session.unwrap_or(origin.leader.pid);
    paneflow_peer::process_session(pid) == Some(pane_session)
}

#[cfg(windows)]
fn belongs_to_pane(pid: u32, started_at: u64, origin: &PaneOrigin) -> bool {
    let Some(job) = origin.job.clone() else {
        return false;
    };
    let leader = paneflow_peer::PaneLeader {
        session: String::new(),
        workspace: None,
        pid: origin.leader.pid,
        started_at: origin.leader.started_at,
        process_session: None,
        job: Some(job),
    };
    matches!(
        paneflow_peer::classify(pid, started_at, &[leader]),
        paneflow_peer::Membership::Pane { .. }
    )
}

#[cfg(not(any(unix, windows)))]
fn belongs_to_pane(_pid: u32, _started_at: u64, _origin: &PaneOrigin) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn runs_as_this_user(pid: u32) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(format!("/proc/{pid}"))
        .is_ok_and(|metadata| metadata.uid() == unsafe { libc::geteuid() })
}

#[cfg(target_os = "macos")]
fn runs_as_this_user(pid: u32) -> bool {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let Ok(pid) = libc::c_int::try_from(pid) else {
        return false;
    };
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast::<libc::c_void>(),
            size,
        )
    };
    written == size && unsafe { info.assume_init() }.pbi_uid == unsafe { libc::geteuid() }
}

#[cfg(windows)]
fn runs_as_this_user(pid: u32) -> bool {
    paneflow_peer::process_runs_as_this_user(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn runs_as_this_user(_pid: u32) -> bool {
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitObservation {
    Notified,
    AlreadyGone,
    Polled,
}

pub enum OwnerExit {
    Watch(ExitSignal, ProcessStamp),
    Gone,
    Poll(ProcessStamp),
}

impl OwnerExit {
    pub fn arm(owner: ProcessStamp) -> Self {
        let still_owner = || paneflow_peer::process_start_time(owner.pid) == Some(owner.started_at);
        #[cfg(windows)]
        let running = |signal: &ExitSignal| !signal.has_exited();
        #[cfg(not(windows))]
        let running = |_: &ExitSignal| true;
        match ExitSignal::open(owner.pid) {
            Ok(signal) if still_owner() && running(&signal) => Self::Watch(signal, owner),
            Ok(_) => Self::Gone,
            Err(_) if !still_owner() => Self::Gone,
            Err(error) => {
                log::warn!(
                    "paneflow-host: OSC 7577 owner {} has no exit notification ({error}); its identity is polled",
                    owner.pid
                );
                Self::Poll(owner)
            }
        }
    }

    pub fn is_watched(&self) -> bool {
        matches!(self, Self::Watch(..))
    }

    pub fn wait(self) -> ExitObservation {
        match self {
            Self::Gone => ExitObservation::AlreadyGone,
            Self::Watch(signal, owner) => match signal.wait() {
                Ok(()) => ExitObservation::Notified,
                Err(error) => {
                    log::warn!(
                        "paneflow-host: waiting on OSC 7577 owner {} failed ({error}); its identity is polled",
                        owner.pid
                    );
                    poll_until_gone(owner)
                }
            },
            Self::Poll(owner) => poll_until_gone(owner),
        }
    }
}

fn poll_until_gone(owner: ProcessStamp) -> ExitObservation {
    while paneflow_peer::process_start_time(owner.pid) == Some(owner.started_at) {
        std::thread::sleep(OWNER_POLL);
    }
    ExitObservation::Polled
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_program_resume::{Outcome, Report};

    fn own_origin() -> PaneOrigin {
        let pid = std::process::id();
        PaneOrigin {
            leader: ProcessStamp {
                pid,
                started_at: paneflow_peer::process_start_time(pid).unwrap(),
            },
            #[cfg(unix)]
            process_session: paneflow_peer::process_session(pid),
            #[cfg(not(unix))]
            process_session: None,
            spawn_cwd: "/spawn".into(),
            sandbox: None,
            #[cfg(windows)]
            job: None,
            helper_dir: None,
        }
    }

    fn report_of(pid: u32, argv: &[&str]) -> Report {
        Report {
            pid,
            time: crate::manifest::now_ms() / 1000,
            action: Action::Argv(argv.iter().map(|element| (*element).to_owned()).collect()),
            cwd: None,
        }
    }

    #[test]
    fn a_token_is_43_url_safe_characters_and_never_repeats() {
        let first = PaneToken::generate().unwrap();
        let second = PaneToken::generate().unwrap();
        assert_eq!(first.expose().len(), 43);
        assert!(
            first
                .expose()
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        );
        assert_ne!(first, second);
        assert!(!format!("{first:?}").contains(first.expose()));
    }

    #[test]
    fn every_token_entry_leaves_wslenv_whatever_its_flags_or_casing() {
        assert_eq!(without_token_entries("FOO/u:OSC7577_TOKEN"), "FOO/u");
        assert_eq!(
            without_token_entries("osc7577_token/u:FOO/u:OSC7577_TOKEN/up:BAR"),
            "FOO/u:BAR"
        );
        assert_eq!(without_token_entries("OSC7577_TOKEN"), "");
        assert_eq!(
            without_token_entries("PANEFLOW_BIN_DIR/up"),
            "PANEFLOW_BIN_DIR/up"
        );
    }

    #[test]
    fn an_elevated_or_root_host_sets_a_token_only_with_the_opt_in() {
        assert!(token_allowed(false, false));
        assert!(!token_allowed(true, false));
        assert!(token_allowed(true, true));
        assert!(is_root_uid(0));
        assert!(!is_root_uid(1000));
        assert!(!token_allowed(is_root_uid(0), false));
        assert!(token_allowed(is_root_uid(0), true));
    }

    #[test]
    fn the_token_variable_is_recognized_whatever_its_casing() {
        assert!(is_token_env_key("OSC7577_TOKEN"));
        assert!(is_token_env_key("osc7577_token"));
        assert!(!is_token_env_key("OSC7501_TOKEN"));
    }

    #[cfg(unix)]
    #[test]
    fn the_first_process_of_the_pane_is_admitted_as_first_process_with_its_os_directory() {
        let origin = own_origin();
        let admission = admit(&report_of(origin.leader.pid, &["nvim"]), &origin).unwrap();
        assert!(admission.first_process);
        assert_eq!(admission.started_at, origin.leader.started_at);
        assert!(admission.ancestors.is_empty());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            assert_eq!(admission.fallback_cwd.source, CwdSource::Owner);
            assert_eq!(
                std::path::Path::new(&admission.fallback_cwd.path),
                std::env::current_dir().unwrap()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_started_as_an_interpreter_with_a_script_is_recorded_with_both() {
        let scratch = tempfile::tempdir().unwrap();
        let script = scratch.path().join("launcher.sh");
        let pid_file = scratch.path().join("owner.pid");
        std::fs::write(&script, "sleep 60 &\necho $! > \"$1\"\nwait\n").unwrap();
        let mut launcher = std::process::Command::new("/bin/sh")
            .arg(&script)
            .arg(&pid_file)
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let owner: u32 = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the launcher never started its child"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let admission = admit_pid(owner, &own_origin());
        let _ = std::process::Command::new("kill")
            .arg(owner.to_string())
            .status();
        let _ = launcher.kill();
        let _ = launcher.wait();
        let admission = admission.unwrap();
        let Some(Fact::Known(parent)) = admission.facts.parent_programs.first() else {
            panic!("the launcher's program is recorded: {:?}", admission.facts);
        };
        assert_eq!(parent.script.as_deref(), script.to_str());
        assert!(
            std::path::Path::new(&parent.executable).is_absolute()
                && std::path::Path::new(&parent.executable).is_file(),
            "{}",
            parent.executable
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            std::path::Path::new(&parent.executable),
            std::fs::canonicalize("/bin/sh").unwrap()
        );
        assert_eq!(
            admission.facts.parent_programs.len(),
            admission.facts.parents.known().unwrap().len()
        );
    }

    #[test]
    fn a_pid_that_does_not_exist_is_never_admitted() {
        let mut child = short_lived_child();
        let pid = child.id();
        child.wait().unwrap();
        assert!(admit(&report_of(pid, &["nvim"]), &own_origin()).is_none());
    }

    #[test]
    fn only_an_accepted_command_names_an_owner_to_watch() {
        let report = report_of(7, &["nvim"]);
        let admission = Admission {
            started_at: 9,
            ancestors: Vec::new(),
            first_process: false,
            fallback_cwd: RecordCwd {
                path: "/".into(),
                source: CwdSource::Spawn,
            },
            sandbox: None,
            facts: Default::default(),
            user: Default::default(),
        };
        assert_eq!(
            accepted_owner(&Outcome::Accepted(report.clone()), Some(&admission)),
            Some(ProcessStamp {
                pid: 7,
                started_at: 9
            })
        );
        assert_eq!(accepted_owner(&Outcome::Accepted(report), None), None);
        let clear = Report {
            action: Action::Clear,
            ..report_of(7, &["nvim"])
        };
        assert_eq!(
            accepted_owner(&Outcome::Accepted(clear), Some(&admission)),
            None
        );
        assert_eq!(
            accepted_owner(&Outcome::Ignored(IgnoreReason::MacMismatch), None),
            None
        );
    }

    #[test]
    fn a_store_over_its_byte_budget_evicts_its_least_recently_updated_records() {
        let mut store = RecordStore::new();
        let admission = |pid: u32| Admission {
            started_at: u64::from(pid),
            ancestors: Vec::new(),
            first_process: false,
            fallback_cwd: RecordCwd {
                path: "/".into(),
                source: CwdSource::Spawn,
            },
            sandbox: None,
            facts: Default::default(),
            user: Default::default(),
        };
        let long = "x".repeat(3000);
        for pid in 1..=12 {
            let report = report_of(pid, &["/opt/editors/nvim", "--listen-secret", &long, &long]);
            let _ = store.apply(
                Outcome::Accepted(report),
                |_| Some(admission(pid)),
                paneflow_peer::process_start_time,
                1_000,
            );
        }
        let notices = fit_store_budget(&mut store);
        assert!(!notices.is_empty());
        for notice in &notices {
            assert!(notice.contains("record of nvim evicted"), "{notice}");
            assert!(!notice.contains("/opt/editors"), "{notice}");
            assert!(!notice.contains("--listen-secret"), "{notice}");
            assert!(!notice.contains(&long), "{notice}");
        }
        assert_eq!(notices.len() + store.records().len(), 12);
        let bytes = store_bytes_in_manifest(&store);
        assert!(bytes <= MAX_STORE_BYTES, "{bytes}");
        assert!(!store.is_empty());
        let owners: Vec<u32> = store
            .records()
            .iter()
            .map(|record| record.owner.pid)
            .collect();
        assert!(owners.contains(&12));
        assert!(!owners.contains(&1));
    }

    #[test]
    fn an_owner_gone_during_the_read_leaves_its_facts_unreadable_and_its_record_kept() {
        let mut child = short_lived_child();
        let pid = child.id();
        let started_at = paneflow_peer::process_start_time(pid).unwrap();
        child.wait().unwrap();
        drop(child);
        let (facts, user) = owner_facts_of(pid, started_at, Fact::Known(vec![ParentKind::Shell]));
        assert_eq!(facts, OwnerFacts::default());
        assert_eq!(user, Fact::Unreadable);
        let mut store = RecordStore::default();
        let admitted = Admission {
            started_at,
            ancestors: Vec::new(),
            first_process: false,
            fallback_cwd: RecordCwd {
                path: "/spawn".into(),
                source: CwdSource::Spawn,
            },
            sandbox: None,
            facts,
            user,
        };
        assert!(store.apply(
            Outcome::Accepted(report_of(pid, &["nvim"])),
            |_| Some(admitted),
            paneflow_peer::process_start_time,
            1_000,
        ));
        let record = &store.records()[0];
        assert_eq!(record.argv, ["nvim"]);
        assert_eq!(record.facts.executable, Fact::Unreadable);
        assert_eq!(record.facts.path, Fact::Unreadable);
        assert_eq!(record.facts.cwd, Fact::Unreadable);
        assert_eq!(record.user, Fact::Unreadable);
    }

    #[test]
    fn a_dropped_report_names_the_pane_process_whose_start_time_is_unreadable() {
        let notice = unreadable_start_time_notice(4242);
        assert!(notice.contains("4242"), "{notice}");
        assert!(notice.contains("dropped"), "{notice}");
        assert_eq!(notice.lines().count(), 1);
    }

    fn short_lived_child() -> std::process::Child {
        #[cfg(windows)]
        let mut command = {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "exit 0"]);
            command
        };
        #[cfg(unix)]
        let mut command = std::process::Command::new("true");
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn an_owner_that_exited_before_its_watch_is_armed_is_gone_at_once() {
        let mut child = short_lived_child();
        let pid = child.id();
        let started_at = paneflow_peer::process_start_time(pid).unwrap_or(1);
        child.wait().unwrap();
        drop(child);
        let exit = OwnerExit::arm(ProcessStamp { pid, started_at });
        assert!(!exit.is_watched());
        assert_eq!(exit.wait(), ExitObservation::AlreadyGone);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_live_owner_is_watched_through_the_kernel_and_reported_when_it_exits() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let owner = ProcessStamp {
            pid: child.id(),
            started_at: paneflow_peer::process_start_time(child.id()).unwrap(),
        };
        let exit = OwnerExit::arm(owner);
        assert!(exit.is_watched());
        let waiter = std::thread::spawn(move || exit.wait());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(waiter.join().unwrap(), ExitObservation::Notified);
    }

    #[cfg(windows)]
    struct PaneChild {
        child: std::process::Child,
        origin: PaneOrigin,
    }

    #[cfg(windows)]
    impl Drop for PaneChild {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[cfg(windows)]
    fn waiting_child_in_its_own_pane_job() -> PaneChild {
        let child = std::process::Command::new("cmd")
            .args(["/D", "/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let job = paneflow_peer::PaneJob::contain(pid, None).unwrap();
        PaneChild {
            origin: PaneOrigin {
                leader: ProcessStamp {
                    pid,
                    started_at: paneflow_peer::process_start_time(pid).unwrap(),
                },
                process_session: None,
                spawn_cwd: r"C:\spawn".into(),
                sandbox: None,
                job: Some(std::sync::Arc::new(job)),
                helper_dir: None,
            },
            child,
        }
    }

    #[cfg(windows)]
    fn pid_of_image(image: &str) -> u32 {
        crate::process::windows_process_entries_named()
            .unwrap()
            .into_iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(image))
            .map(|entry| entry.pid)
            .unwrap_or_else(|| panic!("{image} runs on every Windows"))
    }

    #[cfg(windows)]
    #[test]
    fn a_process_of_the_host_user_in_the_pane_is_admitted_on_windows() {
        let pane = waiting_child_in_its_own_pane_job();
        assert!(runs_as_this_user(pane.child.id()));
        let admission = admit(&report_of(pane.child.id(), &["agy"]), &pane.origin).unwrap();
        assert!(admission.first_process);
        assert_eq!(admission.started_at, pane.origin.leader.started_at);
        assert_eq!(admission.fallback_cwd.source, CwdSource::Owner);
        assert_eq!(admission.facts.parents, Fact::Known(Vec::new()));
    }

    #[cfg(windows)]
    fn same_directory(left: &str, right: &std::path::Path) -> bool {
        std::fs::canonicalize(left).ok() == std::fs::canonicalize(right).ok()
    }

    #[cfg(windows)]
    struct TreeGuard(std::process::Child);

    #[cfg(windows)]
    impl Drop for TreeGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(windows)]
    fn pane_running(
        program: &std::path::Path,
        args: &[&str],
        cwd: &std::path::Path,
        helper_dir: Option<String>,
    ) -> (PaneOrigin, TreeGuard) {
        pane_running_with(program, args, cwd, helper_dir, &[])
    }

    #[cfg(windows)]
    fn pane_running_with(
        program: &std::path::Path,
        args: &[&str],
        cwd: &std::path::Path,
        helper_dir: Option<String>,
        environment: &[(&str, &str)],
    ) -> (PaneOrigin, TreeGuard) {
        let child = std::process::Command::new(program)
            .args(args)
            .envs(environment.iter().copied())
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let job = paneflow_peer::PaneJob::contain(pid, None).unwrap();
        let origin = PaneOrigin {
            leader: ProcessStamp {
                pid,
                started_at: paneflow_peer::process_start_time(pid).unwrap(),
            },
            process_session: None,
            spawn_cwd: r"C:\spawn".into(),
            sandbox: None,
            helper_dir,
            job: Some(std::sync::Arc::new(job)),
        };
        (origin, TreeGuard(child))
    }

    #[cfg(windows)]
    fn descendant_named(root: u32, image: &str) -> u32 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let entries = crate::process::windows_process_entries_named().unwrap();
            let parent_of = |pid: u32| {
                entries
                    .iter()
                    .find(|entry| entry.pid == pid)
                    .map(|entry| entry.parent_pid)
            };
            let found = entries.iter().find(|entry| {
                entry.name.eq_ignore_ascii_case(image) && {
                    let mut current = entry.parent_pid;
                    let mut hops = 0;
                    while current != root && current != 0 && hops < 16 {
                        current = parent_of(current).unwrap_or(0);
                        hops += 1;
                    }
                    current == root
                }
            });
            if let Some(entry) = found {
                return entry.pid;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("no {image} started below process {root}");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_owner_below_the_shim_in_a_powershell_pane_carries_its_facts() {
        let scratch = tempfile::tempdir().unwrap();
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let system =
            std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        let shim = bin.join("claude.exe");
        std::fs::copy(system.join("cmd.exe"), &shim).unwrap();
        let command = format!("& '{}' /D /C ping -n 60 127.0.0.1", shim.display());
        let (origin, _tree) = pane_running(
            &system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            &["-NoProfile", "-NonInteractive", "-Command", &command],
            scratch.path(),
            Some(bin.display().to_string()),
        );
        let owner = descendant_named(origin.leader.pid, "PING.EXE");
        let admission = admit_pid(owner, &origin).unwrap();
        assert!(!admission.first_process);
        assert_eq!(
            admission.facts.parents,
            Fact::Known(vec![ParentKind::Paneflow, ParentKind::Shell])
        );
        let executable = admission.facts.executable.known().unwrap();
        assert!(
            executable.eq_ignore_ascii_case(&system.join("PING.EXE").display().to_string()),
            "{executable}"
        );
        assert_eq!(
            admission.facts.path.known().cloned().flatten(),
            std::env::var("PATH").ok()
        );
        assert_eq!(admission.facts.pathext, std::env::var("PATHEXT").ok());
        assert_eq!(
            admission.user,
            Fact::Known(crate::sandbox::current_user_sid().unwrap())
        );
        assert_eq!(admission.fallback_cwd.source, CwdSource::Owner);
        assert!(same_directory(&admission.fallback_cwd.path, scratch.path()));
        assert_eq!(
            admission.facts.cwd.known(),
            Some(&admission.fallback_cwd.path)
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_parent_started_as_an_interpreter_with_a_script_is_recorded_with_both() {
        let scratch = tempfile::tempdir().unwrap();
        let script = scratch.path().join("launcher.ps1");
        std::fs::write(&script, "ping -n 60 127.0.0.1\n").unwrap();
        let system =
            std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
        let script_text = script.display().to_string();
        let (origin, _tree) = pane_running_with(
            &powershell,
            &["-NoProfile", "-NonInteractive", "-File", &script_text],
            scratch.path(),
            None,
            &[("PSExecutionPolicyPreference", "Bypass")],
        );
        let owner = descendant_named(origin.leader.pid, "PING.EXE");
        let admission = admit_pid(owner, &origin).unwrap();
        assert_eq!(
            admission.facts.parents,
            Fact::Known(vec![ParentKind::Shell])
        );
        let Some(Fact::Known(parent)) = admission.facts.parent_programs.first() else {
            panic!("the launcher's program is recorded: {:?}", admission.facts);
        };
        assert!(
            parent
                .executable
                .eq_ignore_ascii_case(&powershell.display().to_string()),
            "{}",
            parent.executable
        );
        assert_eq!(parent.script.as_deref(), Some(script_text.as_str()));
    }

    #[cfg(windows)]
    #[test]
    fn a_child_of_the_store_powershell_has_its_environment_and_directory_read() {
        let Some(store_pwsh) = std::env::var_os("LOCALAPPDATA")
            .map(|local| {
                std::path::PathBuf::from(local)
                    .join(r"Microsoft\WindowsApps\Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe")
            })
            .filter(|alias| alias.exists())
        else {
            println!("skipped: the Microsoft Store PowerShell is not installed on this machine");
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let (origin, _tree) = pane_running(
            &store_pwsh,
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "ping -n 60 127.0.0.1",
            ],
            scratch.path(),
            None,
        );
        let owner = descendant_named(origin.leader.pid, "PING.EXE");
        let admission = admit_pid(owner, &origin).unwrap();
        assert!(
            admission.facts.path.known().cloned().flatten().is_some(),
            "{:?}",
            admission.facts
        );
        assert!(admission.facts.pathext.is_some());
        assert_eq!(admission.fallback_cwd.source, CwdSource::Owner);
        assert!(same_directory(&admission.fallback_cwd.path, scratch.path()));
        assert_eq!(
            admission.facts.parents,
            Fact::Known(vec![ParentKind::Shell])
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_local_system_process_is_never_admitted_on_windows() {
        let pane = waiting_child_in_its_own_pane_job();
        for image in ["winlogon.exe", "services.exe"] {
            let pid = pid_of_image(image);
            assert!(!runs_as_this_user(pid), "{image}");
            assert!(admit_pid(pid, &pane.origin).is_none(), "{image}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_process_whose_token_cannot_be_opened_is_never_admitted_on_windows() {
        let pane = waiting_child_in_its_own_pane_job();
        let system_process = 4;
        assert!(!runs_as_this_user(system_process));
        assert!(admit_pid(system_process, &pane.origin).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_pane_process_that_exited_before_the_check_is_never_admitted_on_windows() {
        let mut pane = waiting_child_in_its_own_pane_job();
        let pid = pane.child.id();
        pane.child.kill().unwrap();
        pane.child.wait().unwrap();
        let origin = pane.origin.clone();
        drop(pane);
        assert!(!runs_as_this_user(pid));
        assert!(admit_pid(pid, &origin).is_none());
    }
}
