use std::sync::{Arc, Mutex};

use std::path::PathBuf;

use paneflow_api::methods::facts::ProcessRef;
use paneflow_api::methods::program_records::{
    ProgramResumeSummary, ResumeChangeReason, ResumeRecordRow, ResumeSource,
};
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_program_resume::rules::{Fact, ParentKind, PathStyle, UntrustedReason, Verdict};
use paneflow_program_resume::{
    AttemptFailure, AttemptId, AttemptPhase, CwdSource, ProcessStamp, Record, RecordId,
    RecordSource, RecordStore, SandboxStamp,
};
use paneflow_resume_handoff::{CwdSource as HandoffSource, Handoff};

use super::{
    AttemptOutcome, Durability, HostError, PreparedResume, ResumeAttemptReport, ResumeCandidate,
    ResumeRefusal, ResumeRequest, SessionHost, SessionManifest, SessionSummary,
};
use crate::manifest::now_ms;
use crate::persistence::WriteClass;
use crate::program_resume::{self, OwnerExit, PaneToken, ReportSequence};
use crate::resume_launch::{AttemptFiles, Delivery};
use crate::runtime_observer::ForegroundCommand;

pub(super) type OwnerKey = (SessionId, ProcessStamp);

impl super::ScanTarget {
    pub(crate) fn is_launcher(&self, pid: u32, name: &str) -> bool {
        let helper_dir = self
            .manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .launch
            .env
            .get(program_resume::HELPER_DIR_ENV)
            .cloned();
        crate::owner_facts::kind_of_running_process(pid, name, helper_dir.as_deref())
            != ParentKind::Other
    }
}

impl SessionHost {
    pub(super) fn ingest_program_resume(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        generation: SessionGeneration,
        token: &PaneToken,
        sequence: ReportSequence,
    ) {
        let (session, outcome) = {
            let guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.generation != generation || !guard.lifecycle.is_running() {
                return;
            }
            (
                guard.session.clone(),
                program_resume::classify(&sequence, token, &guard.program_resume),
            )
        };
        log::debug!(
            "paneflow-host: session {session}: OSC 7577 {}",
            program_resume::describe(&outcome)
        );
        let admission = match &outcome {
            paneflow_program_resume::Outcome::Accepted(report) => {
                program_resume::admit(report, &sequence.origin)
                    .map(|admission| self.with_kept_variables(report.pid, admission))
            }
            _ => None,
        };
        let reason = match (&outcome, &admission) {
            (paneflow_program_resume::Outcome::Accepted(report), Some(_)) => match report.action {
                paneflow_program_resume::Action::Clear => ResumeChangeReason::Clear,
                paneflow_program_resume::Action::Argv(_) => ResumeChangeReason::Report,
            },
            _ => ResumeChangeReason::Rejected,
        };
        let owner = program_resume::accepted_owner(&outcome, admission.as_ref());
        let lineage: Vec<u32> = admission
            .as_ref()
            .map(|admission| admission.ancestors.iter().map(|stamp| stamp.pid).collect())
            .unwrap_or_default();
        let now = now_ms();
        let mut changed = false;
        #[cfg(test)]
        self.barrier(super::Barrier::ProgramAdmitted);
        self.commit_with_resume_attempt(
            manifest,
            durability,
            Some(generation),
            WriteClass::Critical,
            |record, attempt| {
                if !record.lifecycle.is_running() {
                    return;
                }
                changed = record.program_resume.apply(
                    outcome,
                    |_| admission,
                    paneflow_peer::process_start_time,
                    now,
                );
                if changed {
                    program_resume::fit_store_budget(&mut record.program_resume);
                    self.resume_notices.because(&session, reason);
                    if let Some(owner) = owner {
                        settle_reported_attempt(attempt, owner.pid, &lineage);
                    }
                }
            },
        );
        if let Some(owner) = owner
            && changed
        {
            self.watch_resume_owner(&session, manifest, durability, owner);
        }
    }

    pub(crate) fn detect_foreground_programs(
        &self,
        target: &super::ScanTarget,
        commands: &[ForegroundCommand],
    ) {
        if self.refuses_reported_programs() {
            return;
        }
        let config = crate::resume_rules::ResumeConfig::load(&self.home);
        if config.incomplete
            || !config.mode.advertises()
            || !crate::resume_rules::has_detect_rules(&config)
        {
            return;
        }
        let home = crate::resume_rules::user_home();
        let named: Vec<&ForegroundCommand> = commands
            .iter()
            .filter(|command| {
                !matches!(
                    crate::resume_rules::detected(
                        &config,
                        &command.argv,
                        "",
                        home.as_deref(),
                        None
                    ),
                    Verdict::Untrusted { rule: None, .. }
                )
            })
            .collect();
        if named.is_empty() {
            return;
        }
        let (spawn_cwd, helper_dir, generation) = {
            let guard = target
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                guard.cwd.clone(),
                guard
                    .launch
                    .env
                    .get(program_resume::HELPER_DIR_ENV)
                    .cloned(),
                guard.generation,
            )
        };
        if generation != target.generation {
            return;
        }
        let Some(origin) = pane_origin(&target.runtime, spawn_cwd, helper_dir) else {
            return;
        };
        let Some(durability) = self
            .lock_sessions()
            .get(&target.session)
            .map(|record| Arc::clone(&record.durability))
        else {
            return;
        };
        for command in named {
            self.detect_foreground_program(target, &durability, &origin, &config, command);
        }
    }

    fn detect_foreground_program(
        &self,
        target: &super::ScanTarget,
        durability: &Durability,
        origin: &program_resume::PaneOrigin,
        config: &crate::resume_rules::ResumeConfig,
        command: &ForegroundCommand,
    ) {
        let program = crate::resume_rules::program_name(&command.argv[0]);
        let Some(admission) = program_resume::admit_pid(command.pid, origin)
            .filter(|admission| admission.started_at == command.started_at)
        else {
            return;
        };
        let unwrapped = matches!(
            &admission.facts.parents,
            Fact::Known(parents) if !parents.contains(&ParentKind::Other)
        );
        if !unwrapped {
            log::debug!(
                "paneflow-host: session {}: {program} runs under a wrapper or unknown parents and is not detected",
                target.session
            );
            return;
        }
        if is_paneflow_helper(&admission.facts.executable, origin.helper_dir.as_deref()) {
            log::debug!(
                "paneflow-host: session {}: {program} is a Paneflow shim; the program it starts is detected instead",
                target.session
            );
            return;
        }
        let home = crate::resume_rules::user_home();
        let verdict = crate::resume_rules::detected(
            config,
            &command.argv,
            &admission.fallback_cwd.path,
            home.as_deref(),
            admission.facts.pathext.as_deref(),
        );
        let (rule, extra_argument) = match verdict {
            Verdict::Trusted { rule, .. } => (rule, false),
            Verdict::Untrusted {
                rule: Some(rule),
                reason: UntrustedReason::ExtraArgument,
            } => (rule, true),
            verdict => {
                log::debug!(
                    "paneflow-host: session {}: {program} matches no detect rule ({})",
                    target.session,
                    verdict.reason().map_or("no_rule", UntrustedReason::as_str)
                );
                return;
            }
        };
        let owner = ProcessStamp {
            pid: command.pid,
            started_at: command.started_at,
        };
        let mut changed = false;
        #[cfg(test)]
        self.barrier(super::Barrier::ProgramAdmitted);
        self.commit(
            &target.manifest,
            durability,
            Some(target.generation),
            WriteClass::Critical,
            |record| {
                if !record.lifecycle.is_running() {
                    return;
                }
                let shimmed = admission
                    .ancestors
                    .first()
                    .filter(|_| {
                        matches!(
                            &admission.facts.parents,
                            Fact::Known(parents) if parents.first() == Some(&ParentKind::Paneflow)
                        )
                    })
                    .and_then(|parent| {
                        record
                            .program_resume
                            .records()
                            .iter()
                            .find(|held| held.owner == *parent)
                            .map(|held| held.id)
                    });
                changed = match shimmed {
                    _ if extra_argument => record.program_resume.detect_with_extra_argument(
                        owner,
                        program.clone(),
                        rule.clone(),
                        admission.clone(),
                        now_ms(),
                    ),
                    Some(id) => record
                        .program_resume
                        .hand_to_child(id, owner, admission.clone()),
                    None => record.program_resume.detect(
                        owner,
                        command.argv.clone(),
                        admission.clone(),
                        now_ms(),
                    ),
                };
                if changed {
                    program_resume::fit_store_budget(&mut record.program_resume);
                    self.resume_notices
                        .because(&target.session, ResumeChangeReason::Detected);
                }
            },
        );
        if changed {
            log::info!(
                "paneflow-host: session {}: recorded {program} through the detect rule {rule}",
                target.session
            );
            self.watch_resume_owner(&target.session, &target.manifest, durability, owner);
        }
    }

    pub(super) fn watch_resume_owner(
        &self,
        session: &SessionId,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        owner: ProcessStamp,
    ) {
        let key: OwnerKey = (session.clone(), owner);
        if !self.lock_resume_watches().insert(key.clone()) {
            return;
        }
        let exit = OwnerExit::arm(owner);
        let host = self.weak_self();
        let manifest = Arc::clone(manifest);
        let durability = Arc::clone(durability);
        let watched = key.clone();
        let spawned = std::thread::Builder::new()
            .name("paneflow-host-resume-owner".into())
            .stack_size(program_resume::OWNER_WATCH_STACK_BYTES)
            .spawn(move || {
                let observed = exit.wait();
                log::debug!(
                    "paneflow-host: OSC 7577 owner {} ended ({observed:?})",
                    watched.1.pid
                );
                let grace = host.upgrade().and_then(|host| {
                    host.mark_resume_owner_exited(&manifest, &durability, watched.1)
                        .then_some(host.timings.resume_exit_grace)
                });
                if let Some(grace) = grace {
                    std::thread::sleep(grace);
                    if let Some(host) = host.upgrade() {
                        host.remove_exited_resume_records(&manifest, &durability);
                    }
                }
                if let Some(host) = host.upgrade() {
                    host.lock_resume_watches().remove(&watched);
                }
            });
        if let Err(error) = spawned {
            log::warn!(
                "paneflow-host: the exit of OSC 7577 owner {} cannot be watched ({error}); its record stays until the session ends",
                owner.pid
            );
            self.lock_resume_watches().remove(&key);
        }
    }

    fn mark_resume_owner_exited(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        owner: ProcessStamp,
    ) -> bool {
        if self.is_shutting_down() {
            return false;
        }
        let now = now_ms();
        let mut marked = false;
        self.commit(manifest, durability, None, WriteClass::Critical, |record| {
            marked = record.program_resume.owner_exited(owner, now);
        });
        marked
    }

    fn remove_exited_resume_records(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
    ) {
        if self.is_shutting_down() {
            return;
        }
        let now = now_ms();
        self.commit(manifest, durability, None, WriteClass::Critical, |record| {
            if record
                .program_resume
                .remove_exited(now, self.timings.resume_exit_grace)
            {
                self.resume_notices
                    .because(&record.session, ResumeChangeReason::OwnerExited);
            }
        });
    }

    fn lock_resume_watches(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashSet<OwnerKey>> {
        self.resume_watches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn watched_resume_owners(&self) -> usize {
        self.lock_resume_watches().len()
    }
}

fn settle_reported_attempt(attempt: &mut Option<ResumeAttemptReport>, pid: u32, lineage: &[u32]) {
    if let Some(report) = attempt.as_mut().filter(|report| {
        report.outcome == AttemptOutcome::Started
            && report
                .pid
                .is_some_and(|started| started == pid || lineage.contains(&started))
    }) {
        report.outcome = AttemptOutcome::Settled;
        report.pid = Some(pid);
    }
}

pub(super) struct EarlyStart {
    pub(super) attempt: AttemptId,
    program: ProcessStamp,
    unplaced_caller: Option<ProcessStamp>,
}

pub(super) struct ShellView<'a> {
    pub shell: &'a str,
    pub args: &'a [String],
    pub env: &'a std::collections::BTreeMap<String, String>,
}

impl<'a> ShellView<'a> {
    pub(super) fn of(manifest: &'a SessionManifest) -> Self {
        Self {
            shell: &manifest.launch.shell,
            args: &manifest.launch.args,
            env: &manifest.launch.env,
        }
    }

    fn delivery(&self) -> Option<Delivery> {
        crate::resume_launch::delivery(self.shell, self.args, self.env)
    }
}

pub(super) struct Judged {
    rule: Option<String>,
    outcome: Result<Restart, ResumeRefusal>,
}

struct Restart {
    program_path: String,
    command: Vec<String>,
    variables: Vec<(String, String)>,
}

pub(super) struct ResumePlan {
    pub rule: Option<String>,
    pub attempt: AttemptId,
    pub handoff: Handoff,
    pub record: Option<(RecordId, u64)>,
    pub delivery: Delivery,
    pub launcher: PathBuf,
    pub shell_cwd: Option<PathBuf>,
}

impl ResumePlan {
    pub(super) fn report(&self, outcome: AttemptOutcome) -> ResumeAttemptReport {
        ResumeAttemptReport {
            attempt: Some(self.attempt.clone()),
            record: self.record.map(|(id, _)| id),
            outcome,
            reason: None,
            program: self.handoff.argv.first().cloned(),
            pid: None,
        }
    }
}

pub(super) fn refused_report(
    refusal: ResumeRefusal,
    record: Option<RecordId>,
) -> ResumeAttemptReport {
    ResumeAttemptReport {
        attempt: None,
        record,
        outcome: AttemptOutcome::Refused,
        reason: Some(refusal.reason().to_owned()),
        program: None,
        pid: None,
    }
}

pub(super) struct UntakenAttempt {
    pub(super) session: SessionId,
    record: RecordId,
    attempt: AttemptId,
    handoff: std::path::PathBuf,
}

pub(super) fn close_untaken_attempts(
    manifest: &mut SessionManifest,
    session_dir: &std::path::Path,
) -> Vec<UntakenAttempt> {
    let untaken: Vec<_> = manifest
        .program_resume
        .records()
        .iter()
        .filter_map(|record| {
            let attempt = record
                .attempt
                .as_ref()
                .filter(|attempt| attempt.phase == AttemptPhase::Prepared)?;
            let handoff = crate::resume_launch::handoff_path(session_dir, &attempt.id);
            crate::session_data::holds_file(&handoff).then(|| UntakenAttempt {
                session: manifest.session.clone(),
                record: record.id,
                attempt: attempt.id.clone(),
                handoff,
            })
        })
        .collect();
    for closed in &untaken {
        let _ = manifest
            .program_resume
            .attempt_failed(&closed.attempt, AttemptFailure::ShellNotStarted);
    }
    untaken
}

pub(super) fn close_unlaunched_attempt(
    store: &mut RecordStore,
    report: &mut Option<ResumeAttemptReport>,
) -> Option<AttemptId> {
    let report = report.as_mut().filter(|report| report.outcome.is_open())?;
    let attempt = report.attempt.clone()?;
    let failure = AttemptFailure::ShellNotStarted;
    let _ = store.attempt_failed(&attempt, failure);
    report.outcome = AttemptOutcome::Failed;
    report.reason = Some(attempt_failure_reason(failure).to_owned());
    Some(attempt)
}

fn owner_name(record: &Record, program: &str) -> String {
    record
        .facts
        .executable
        .known()
        .map(|executable| PathStyle::host().file_name(executable))
        .and_then(crate::program_status::one_line)
        .unwrap_or_else(|| program.to_owned())
}

pub(super) fn restart_cwd(prior: &SessionManifest) -> PathBuf {
    if prior.launch.sandbox {
        return super::launch_cwd(Some(&prior.cwd), true);
    }
    let resumed = prior
        .current_cwd
        .as_deref()
        .filter(|cwd| std::path::Path::new(cwd).is_dir())
        .unwrap_or(prior.cwd.as_str());
    super::resolve_cwd(Some(resumed))
}

fn sandbox_now(manifest: &SessionManifest, live: bool) -> Option<SandboxStamp> {
    manifest.launch.sandbox.then(|| SandboxStamp {
        root: if live {
            manifest.cwd.clone()
        } else {
            restart_cwd(manifest).display().to_string()
        },
        unix_scope: manifest.launch.sandbox_unix_scope,
    })
}

fn is_paneflow_helper(executable: &Fact<String>, helper_dir: Option<&str>) -> bool {
    executable.known().is_some_and(|executable| {
        crate::owner_facts::running_program_kind(Some(executable), None, helper_dir)
            == ParentKind::Paneflow
    })
}

fn handoff_source(source: CwdSource) -> HandoffSource {
    match source {
        CwdSource::Report => HandoffSource::Report,
        CwdSource::Owner => HandoffSource::Owner,
        CwdSource::Spawn => HandoffSource::Spawn,
    }
}

pub(super) fn record_block(
    delivery: Option<Delivery>,
    manifest: &SessionManifest,
    record: &Record,
    live: bool,
) -> Option<ResumeRefusal> {
    if record.first_process {
        return Some(ResumeRefusal::FirstProcess);
    }
    if record.sandbox != sandbox_now(manifest, live) {
        return Some(ResumeRefusal::SandboxChanged);
    }
    if delivery.is_none() {
        return Some(ResumeRefusal::ShellUnsupported);
    }
    if !std::path::Path::new(&record.cwd).is_dir() {
        return Some(ResumeRefusal::DirGone);
    }
    None
}

impl SessionHost {
    pub(super) fn shell_delivery(
        &self,
        view: &ShellView<'_>,
        session: &SessionId,
    ) -> Option<Delivery> {
        let delivery = view.delivery()?;
        if delivery == Delivery::CmdScript {
            let launcher = self.helper_dir().map(crate::resume_launch::launcher_path);
            let scripts_safe = crate::resume_launch::cmd_safe_path(&self.session_data_dir(session));
            let launcher_safe = launcher
                .as_deref()
                .is_none_or(crate::resume_launch::cmd_safe_path);
            if !(scripts_safe && launcher_safe) {
                return None;
            }
        }
        Some(delivery)
    }

    pub(super) fn plan_resume(
        &self,
        view: &ShellView<'_>,
        manifest: &SessionManifest,
        request: &ResumeRequest,
        live: bool,
    ) -> Result<ResumePlan, ResumeRefusal> {
        let id = request.record.ok_or(ResumeRefusal::InvalidCommand)?;
        if self.refuses_reported_programs() {
            return Err(ResumeRefusal::Elevated);
        }
        let launcher = self
            .helper_dir()
            .map(crate::resume_launch::launcher_path)
            .filter(|path| path.is_file())
            .ok_or(ResumeRefusal::LauncherMissing)?;
        let delivery = self
            .shell_delivery(view, &manifest.session)
            .ok_or(ResumeRefusal::ShellUnsupported)?;
        let attempt =
            crate::resume_launch::new_attempt().ok_or(ResumeRefusal::HandoffUnwritable)?;
        let sandboxed = manifest.launch.sandbox;
        let shell_cwd = |cwd: &str| {
            let path = PathBuf::from(cwd);
            (!sandboxed && path.is_dir()).then_some(path)
        };
        let record = manifest
            .program_resume
            .get(id)
            .ok_or(ResumeRefusal::UnknownRecord)?;
        let judged = self.judge_record(manifest, record, Some(delivery), live);
        let Restart {
            program_path,
            command,
            variables,
        } = judged.outcome?;
        Ok(ResumePlan {
            rule: judged.rule,
            handoff: Handoff {
                attempt: attempt.to_string(),
                cwd: record.cwd.clone(),
                cwd_source: handoff_source(record.cwd_source),
                program_path: Some(program_path),
                argv: command,
                variables,
            },
            attempt,
            record: Some((id, record.revision)),
            delivery,
            launcher,
            shell_cwd: shell_cwd(&record.cwd),
        })
    }

    pub(super) fn judge_record(
        &self,
        manifest: &SessionManifest,
        record: &Record,
        delivery: Option<Delivery>,
        live: bool,
    ) -> Judged {
        let refused = |reason| Judged {
            rule: None,
            outcome: Err(reason),
        };
        match self.record_gate(manifest, record, delivery, live) {
            Err(reason) => refused(reason),
            Ok(config) => {
                if let Some(rule) = &record.extra_argument_for {
                    return if config.rules.rule(rule).is_some() {
                        Judged {
                            rule: Some(rule.clone()),
                            outcome: Err(ResumeRefusal::Untrusted(UntrustedReason::ExtraArgument)),
                        }
                    } else {
                        refused(ResumeRefusal::Untrusted(UntrustedReason::NoRule))
                    };
                }
                let home = crate::resume_rules::user_home();
                let files = crate::resume_rules::HostFiles::for_record(record, self.helper_dir());
                match crate::resume_rules::decide(&config, record, home.as_deref(), &files) {
                    crate::resume_rules::Decision::Trusted { rule, .. }
                        if self.shares_detected_folder(
                            manifest,
                            record,
                            &rule,
                            &config,
                            home.as_deref(),
                        ) =>
                    {
                        Judged {
                            rule: Some(rule),
                            outcome: Err(ResumeRefusal::SharedFolder),
                        }
                    }
                    crate::resume_rules::Decision::Trusted {
                        rule,
                        command,
                        program_path,
                        variables,
                    } => Judged {
                        rule: Some(rule),
                        outcome: Ok(Restart {
                            program_path,
                            command,
                            variables,
                        }),
                    },
                    crate::resume_rules::Decision::Untrusted { rule, reason } => Judged {
                        rule,
                        outcome: Err(ResumeRefusal::Untrusted(reason)),
                    },
                }
            }
        }
    }

    fn shares_detected_folder(
        &self,
        manifest: &SessionManifest,
        record: &Record,
        rule: &str,
        config: &crate::resume_rules::ResumeConfig,
        home: Option<&str>,
    ) -> bool {
        if record.source != RecordSource::Detected
            || !crate::resume_rules::runs_fixed_words(config, rule)
        {
            return false;
        }
        let mut others: Vec<Record> = {
            let sessions = self.lock_sessions();
            sessions
                .iter()
                .filter(|(session, _)| **session != manifest.session)
                .flat_map(|(_, other)| {
                    other
                        .manifest
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .program_resume
                        .records()
                        .iter()
                        .filter(|other| {
                            other.source == RecordSource::Detected
                                && other.extra_argument_for.is_none()
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        others.extend(
            self.lock_shared_folder_records()
                .iter()
                .filter(|(session, _)| *session != manifest.session)
                .map(|(_, record)| record.clone()),
        );
        let style = PathStyle::host();
        others.iter().any(|other| {
            style.same_path(&other.cwd, &record.cwd)
                && matches!(
                    crate::resume_rules::detected(
                        config,
                        &other.argv,
                        &other.cwd,
                        home,
                        other.facts.pathext.as_deref(),
                    ),
                    Verdict::Trusted { rule: ref other_rule, .. } if other_rule == rule
                )
        })
    }

    pub(super) fn remember_shared_folder(&self, session: &SessionId, record: Record) {
        let mut remembered = self.lock_shared_folder_records();
        remembered.retain(|(held, _)| held != session);
        remembered.push((session.clone(), record));
    }

    fn lock_shared_folder_records(&self) -> std::sync::MutexGuard<'_, Vec<(SessionId, Record)>> {
        self.shared_folder_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn record_gate(
        &self,
        manifest: &SessionManifest,
        record: &Record,
        delivery: Option<Delivery>,
        live: bool,
    ) -> Result<crate::resume_rules::ResumeConfig, ResumeRefusal> {
        if self.refuses_reported_programs() {
            return Err(ResumeRefusal::Elevated);
        }
        let config = crate::resume_rules::ResumeConfig::load(&self.home);
        if !config.mode.advertises() {
            return Err(ResumeRefusal::ResumeOff);
        }
        if !record.settled() {
            return Err(ResumeRefusal::AlreadyTried);
        }
        if let Some(block) = record_block(delivery, manifest, record, live) {
            return Err(block);
        }
        match (&record.user, crate::owner_facts::user(std::process::id())) {
            (Fact::Known(owner), Fact::Known(host)) if *owner != host => {
                return Err(ResumeRefusal::UserDiffers);
            }
            (Fact::Known(_), Fact::Known(_)) => {}
            _ => {
                return Err(ResumeRefusal::Untrusted(UntrustedReason::LaunchUnreadable));
            }
        }
        Ok(config)
    }

    pub fn resume_records(
        &self,
        session: Option<&SessionId>,
    ) -> Result<Vec<ResumeRecordRow>, HostError> {
        let manifests: Vec<(SessionManifest, bool)> = {
            let sessions = self.lock_sessions();
            let held = |record: &super::SessionRecord| {
                let manifest = record
                    .manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                (manifest, record.is_live() || record.launch.is_some())
            };
            match session {
                Some(session) => vec![
                    sessions
                        .get(session)
                        .map(held)
                        .ok_or_else(|| HostError::SessionNotFound(session.clone()))?,
                ],
                None => sessions.values().map(held).collect(),
            }
        };
        Ok(manifests
            .iter()
            .flat_map(|(manifest, live)| self.resume_rows(manifest, *live))
            .collect())
    }

    fn resume_rows(&self, manifest: &SessionManifest, live: bool) -> Vec<ResumeRecordRow> {
        let view = ShellView {
            shell: &manifest.launch.shell,
            args: &crate::resume_launch::integration_args(
                &manifest.launch.shell,
                &manifest.launch.args,
            ),
            env: &manifest.launch.env,
        };
        let delivery = self.shell_delivery(&view, &manifest.session);
        let chosen = manifest.program_resume.candidate().map(|record| record.id);
        let mut records: Vec<&Record> = manifest.program_resume.records().iter().collect();
        records.sort_by_key(|record| std::cmp::Reverse(record.revision));
        records
            .into_iter()
            .map(|record| {
                let judged = self.judge_record(manifest, record, delivery, live);
                let program = record
                    .argv
                    .first()
                    .map(|program| crate::resume_rules::program_name(program))
                    .unwrap_or_default();
                let (restart, refusal) = match judged.outcome {
                    Ok(restart) => (Some(restart), None),
                    Err(refusal) => (None, Some(refusal.reason().to_owned())),
                };
                let trusted = restart.is_some();
                let (program_path, command, variables) = match restart {
                    Some(restart) => (
                        Some(restart.program_path),
                        Some(restart.command),
                        restart.variables,
                    ),
                    None => (
                        None,
                        judged.rule.as_ref().map(|_| vec![program.clone()]),
                        Vec::new(),
                    ),
                };
                ResumeRecordRow {
                    session: manifest.session.to_string(),
                    summary: ProgramResumeSummary {
                        record: record.id.get(),
                        owner: ProcessRef {
                            pid: record.owner.pid,
                            name: owner_name(record, &program),
                        },
                        program,
                        cwd: record.cwd.clone(),
                        reported_at: record.accepted_at_ms,
                        source: match record.source {
                            RecordSource::Reported => ResumeSource::Report,
                            RecordSource::Detected => ResumeSource::Detected,
                        },
                        chosen: chosen == Some(record.id),
                        trusted,
                        rule: judged.rule,
                        untrusted_reason: refusal,
                    },
                    program_path,
                    reported_command: if command.as_ref() == Some(&record.argv) {
                        Vec::new()
                    } else {
                        record.argv.clone()
                    },
                    command,
                    env: variables
                        .into_iter()
                        .map(|(name, value)| format!("{name}={value}"))
                        .collect(),
                    env_withheld: false,
                }
            })
            .collect()
    }

    fn with_kept_variables(
        &self,
        pid: u32,
        mut admission: paneflow_program_resume::Admission,
    ) -> paneflow_program_resume::Admission {
        admission.facts.variables = self.kept_variables_of(ProcessStamp {
            pid,
            started_at: admission.started_at,
        });
        admission
    }

    pub(super) fn kept_variables_of(
        &self,
        owner: ProcessStamp,
    ) -> std::collections::BTreeMap<String, String> {
        let config = crate::resume_rules::ResumeConfig::load(&self.home);
        crate::owner_facts::environment_variables(owner.pid)
            .filter(|_| paneflow_peer::process_start_time(owner.pid) == Some(owner.started_at))
            .map(|environment| crate::resume_rules::variables_to_keep(&config, &environment))
            .unwrap_or_default()
    }

    pub(super) fn withdraw_untaken_handoff(&self, closed: &UntakenAttempt) {
        let withdrawn = crate::session_data::remove(&closed.handoff);
        crate::resume_launch::remove_attempt_files(&closed.handoff);
        if !withdrawn.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
            return;
        }
        let manifest = self
            .lock_sessions()
            .get(&closed.session)
            .map(|record| Arc::clone(&record.manifest));
        let Some(manifest) = manifest else {
            return;
        };
        let _ = manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .program_resume
            .begin_attempt(closed.record, closed.attempt.clone());
        if let Err(error) = self.persist_record(&closed.session, WriteClass::Critical) {
            log::warn!(
                "paneflow-host: cannot record that session {} may have started its program: {error}",
                closed.session
            );
        }
    }

    pub(super) fn write_resume_handoff(
        &self,
        session: &SessionId,
        plan: &ResumePlan,
    ) -> Result<AttemptFiles, ResumeRefusal> {
        let dir = self.session_data_dir(session);
        let files = crate::resume_launch::write_handoff(&dir, &plan.handoff, &plan.attempt)
            .map(AttemptFiles::removed_unless_left)
            .map_err(|error| {
                log::warn!(
                    "paneflow-host: session {session}: the resume handoff could not be written: {error}"
                );
                ResumeRefusal::HandoffUnwritable
            })?;
        if plan.delivery == Delivery::CmdScript
            && let Err(error) =
                crate::resume_launch::write_cmd_script(&plan.launcher, files.handoff())
        {
            log::warn!(
                "paneflow-host: session {session}: the cmd resume script could not be written: {error}"
            );
            return Err(ResumeRefusal::HandoffUnwritable);
        }
        Ok(files)
    }

    pub(super) fn resume_candidate(
        &self,
        manifest: &SessionManifest,
        live: bool,
    ) -> Option<ResumeCandidate> {
        let record = manifest.program_resume.candidate()?;
        let view = ShellView {
            shell: &manifest.launch.shell,
            args: &crate::resume_launch::integration_args(
                &manifest.launch.shell,
                &manifest.launch.args,
            ),
            env: &manifest.launch.env,
        };
        Some(ResumeCandidate {
            record: record.id,
            argv: record.argv.clone(),
            cwd: record.cwd.clone(),
            cwd_source: record.cwd_source,
            owner_pid: record.owner.pid,
            accepted_at_ms: record.accepted_at_ms,
            settled: record.settled(),
            blocked: self
                .refuses_reported_programs()
                .then_some(ResumeRefusal::Elevated)
                .or_else(|| {
                    record_block(
                        self.shell_delivery(&view, &manifest.session),
                        manifest,
                        record,
                        live,
                    )
                }),
        })
    }

    fn refuses_reported_programs(&self) -> bool {
        self.elevated.load(std::sync::atomic::Ordering::Acquire)
            && !self.current_spawn_settings().accept_elevated
    }

    pub(super) fn with_resume_candidate(&self, mut summary: SessionSummary) -> SessionSummary {
        let live = summary.live || summary.pending_launch;
        summary.resume_candidate = self.resume_candidate(&summary.manifest, live);
        summary
    }

    pub fn prepare_resume(
        &self,
        session: &SessionId,
        request: &ResumeRequest,
    ) -> Result<PreparedResume, HostError> {
        let (manifest, durability, snapshot, live) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            if record.is_starting() {
                return Err(HostError::LaunchPending(session.clone()));
            }
            let snapshot = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            (
                Arc::clone(&record.manifest),
                Arc::clone(&record.durability),
                snapshot,
                record.is_live(),
            )
        };
        if !live {
            return Err(HostError::SessionNotLive(session.clone()));
        }
        let plan = self
            .plan_resume(&ShellView::of(&snapshot), &snapshot, request, true)
            .map_err(|refusal| self.refuse_resume(session, refusal, request.record))?;
        let files = self
            .write_resume_handoff(session, &plan)
            .map_err(|refusal| self.refuse_resume(session, refusal, request.record))?;
        if let Some((id, revision)) = plan.record {
            let mut bound = false;
            self.commit_with_resume_attempt(
                &manifest,
                &durability,
                Some(snapshot.generation),
                WriteClass::Critical,
                |current, report| {
                    let unchanged = current
                        .program_resume
                        .get(id)
                        .is_some_and(|record| record.revision == revision);
                    bound = unchanged
                        && current
                            .program_resume
                            .begin_attempt(id, plan.attempt.clone())
                            .is_ok();
                    if bound {
                        *report = Some(plan.report(AttemptOutcome::Prepared));
                    }
                },
            );
            if !bound {
                return Err(self.refuse_resume(session, ResumeRefusal::UnknownRecord, Some(id)));
            }
        } else {
            self.note_resume_attempt(session, plan.report(AttemptOutcome::Prepared));
        }
        let prepared = PreparedResume {
            attempt: plan.attempt.clone(),
            launcher: plan.launcher.display().to_string(),
            handoff: files.handoff().display().to_string(),
            record: plan.record.map(|(id, _)| id),
        };
        files.leave_to_the_launcher();
        Ok(prepared)
    }

    fn refuse_resume(
        &self,
        session: &SessionId,
        refusal: ResumeRefusal,
        record: Option<RecordId>,
    ) -> HostError {
        self.note_resume_attempt(session, refused_report(refusal, record));
        HostError::ResumeRefused(refusal)
    }

    pub(super) fn note_resume_attempt(&self, session: &SessionId, report: ResumeAttemptReport) {
        if let Some(record) = self.lock_sessions().get_mut(session) {
            record.resume_attempt = Some(report);
        }
    }

    pub fn discard_resume(
        &self,
        session: &SessionId,
        record: RecordId,
    ) -> Result<SessionSummary, HostError> {
        let (manifest, durability) = {
            let sessions = self.lock_sessions();
            let entry = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            (Arc::clone(&entry.manifest), Arc::clone(&entry.durability))
        };
        let mut discarded = false;
        self.commit(
            &manifest,
            &durability,
            None,
            WriteClass::Critical,
            |current| {
                discarded = current.program_resume.discard(record);
            },
        );
        if !discarded {
            return Err(HostError::ResumeRefused(ResumeRefusal::UnknownRecord));
        }
        self.inspect(session)
    }

    pub fn resume_attempt(
        &self,
        session: &SessionId,
        attempt: &AttemptId,
        outcome: ReportedAttempt,
    ) -> Result<ResumeAttemptReport, HostError> {
        if let ReportedAttempt::Started { pid } = outcome
            && let Some(held) = self.hold_early_start(session, attempt, pid, None)
        {
            return Ok(held);
        }
        self.record_attempt(session, attempt, outcome, None, WriteClass::Critical)
    }

    pub fn resume_start_from_unplaced_caller(
        &self,
        session: &SessionId,
        attempt: &AttemptId,
        pid: u32,
        caller: ProcessStamp,
    ) -> Option<ResumeAttemptReport> {
        if let Some(held) = self.hold_early_start(session, attempt, pid, Some(caller)) {
            return Some(held);
        }
        if !self.runs_in_pane(session, caller) {
            return None;
        }
        self.record_attempt(
            session,
            attempt,
            ReportedAttempt::Started { pid },
            None,
            WriteClass::Critical,
        )
        .ok()
    }

    fn hold_early_start(
        &self,
        session: &SessionId,
        attempt: &AttemptId,
        pid: u32,
        unplaced_caller: Option<ProcessStamp>,
    ) -> Option<ResumeAttemptReport> {
        let started_at = paneflow_peer::process_start_time(pid)?;
        let mut sessions = self.lock_sessions();
        let record = sessions.get_mut(session)?;
        let report = record.resume_attempt.as_ref().filter(|report| {
            report.attempt.as_ref() == Some(attempt) && report.outcome == AttemptOutcome::Prepared
        })?;
        let launch = record
            .launch
            .as_mut()
            .filter(|launch| launch.early_start.is_none())?;
        launch.early_start = Some(EarlyStart {
            attempt: attempt.clone(),
            program: ProcessStamp { pid, started_at },
            unplaced_caller,
        });
        Some(report.clone())
    }

    pub(super) fn settle_early_start(&self, session: &SessionId, early: EarlyStart) {
        let EarlyStart {
            attempt,
            program,
            unplaced_caller,
        } = early;
        let settled = if unplaced_caller.is_none_or(|caller| self.runs_in_pane(session, caller)) {
            self.record_attempt(
                session,
                &attempt,
                ReportedAttempt::Started { pid: program.pid },
                Some(program.started_at),
                WriteClass::Final,
            )
        } else {
            Err(HostError::ResumeRefused(ResumeRefusal::NotInPane))
        };
        if let Err(error) = settled {
            log::warn!(
                "paneflow-host: session {session}: the start notice of resume attempt {attempt}, received before its launch was recorded, is refused: {error}"
            );
        }
    }

    fn runs_in_pane(&self, session: &SessionId, process: ProcessStamp) -> bool {
        matches!(
            paneflow_peer::classify(process.pid, process.started_at, &self.pane_leaders()),
            paneflow_peer::Membership::Pane { session: found, .. } if found == session.as_str()
        )
    }

    fn record_attempt(
        &self,
        session: &SessionId,
        attempt: &AttemptId,
        outcome: ReportedAttempt,
        expected_start: Option<u64>,
        class: WriteClass,
    ) -> Result<ResumeAttemptReport, HostError> {
        let (manifest, durability, runtime, pending) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            (
                Arc::clone(&record.manifest),
                Arc::clone(&record.durability),
                record.runtime.clone(),
                record.resume_attempt.clone(),
            )
        };
        let pending = pending
            .filter(|report| report.attempt.as_ref() == Some(attempt))
            .filter(|report| report.outcome.is_open())
            .ok_or(HostError::ResumeRefused(ResumeRefusal::UnknownAttempt))?;
        let _ = crate::session_data::remove(&crate::resume_launch::cmd_script_path(
            &crate::resume_launch::handoff_path(&self.session_data_dir(session), attempt),
        ));
        let mut published = None;
        match outcome {
            ReportedAttempt::Started { pid } => {
                if pending.outcome != AttemptOutcome::Prepared {
                    return Err(HostError::ResumeRefused(ResumeRefusal::UnknownAttempt));
                }
                let (spawn_cwd, helper_dir, generation) = {
                    let guard = manifest
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (
                        guard.cwd.clone(),
                        guard
                            .launch
                            .env
                            .get(crate::program_resume::HELPER_DIR_ENV)
                            .cloned(),
                        guard.generation,
                    )
                };
                let origin = runtime
                    .as_deref()
                    .filter(|runtime| runtime.is_live())
                    .and_then(|runtime| pane_origin(runtime, spawn_cwd, helper_dir))
                    .ok_or(HostError::ResumeRefused(ResumeRefusal::NotInPane))?;
                let admission = crate::program_resume::admit_pid(pid, &origin)
                    .filter(|admission| {
                        expected_start.is_none_or(|expected| expected == admission.started_at)
                    })
                    .ok_or(HostError::ResumeRefused(ResumeRefusal::NotInPane))?;
                let owner = ProcessStamp {
                    pid,
                    started_at: admission.started_at,
                };
                let mut holder = owner;
                self.commit_with_resume_attempt(
                    &manifest,
                    &durability,
                    Some(generation),
                    class,
                    |current, report| {
                        let Some(report) = report.as_mut().filter(|report| {
                            report.attempt.as_ref() == Some(attempt)
                                && report.outcome == AttemptOutcome::Prepared
                        }) else {
                            return;
                        };
                        let mut settled = false;
                        if report.record.is_some() {
                            let Ok(moved) = current.program_resume.attempt_started(
                                attempt,
                                owner,
                                admission.ancestors,
                                admission.facts,
                                admission.user,
                            ) else {
                                return;
                            };
                            if let Some(record) = current.program_resume.get(moved) {
                                settled = record.settled();
                                holder = record.owner;
                            }
                        }
                        report.outcome = if settled {
                            AttemptOutcome::Settled
                        } else {
                            AttemptOutcome::Started
                        };
                        report.pid = Some(holder.pid);
                        published = Some(report.clone());
                    },
                );
                if published
                    .as_ref()
                    .is_some_and(|report| report.record.is_some())
                {
                    self.watch_resume_owner(session, &manifest, &durability, holder);
                }
            }
            ReportedAttempt::Failed(failure) => {
                self.commit_with_resume_attempt(
                    &manifest,
                    &durability,
                    None,
                    class,
                    |current, report| {
                        let Some(report) = report.as_mut().filter(|report| {
                            report.attempt.as_ref() == Some(attempt) && report.outcome.is_open()
                        }) else {
                            return;
                        };
                        if report.record.is_some()
                            && current
                                .program_resume
                                .attempt_failed(attempt, failure)
                                .is_err()
                        {
                            return;
                        }
                        report.outcome = AttemptOutcome::Failed;
                        report.reason = Some(attempt_failure_reason(failure).to_owned());
                        published = Some(report.clone());
                    },
                );
            }
        }
        let updated = published.ok_or(HostError::ResumeRefused(ResumeRefusal::UnknownAttempt))?;
        log::info!(
            "paneflow-host: session {session}: resume attempt {attempt} {:?}{}",
            updated.outcome,
            updated
                .reason
                .as_deref()
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default()
        );
        Ok(updated)
    }

    pub(super) fn settle_started_attempt(&self, session: &SessionId) {
        let target = self
            .lock_sessions()
            .get(session)
            .filter(|record| {
                record
                    .resume_attempt
                    .as_ref()
                    .is_some_and(|report| report.outcome == AttemptOutcome::Started)
            })
            .map(|record| (Arc::clone(&record.manifest), Arc::clone(&record.durability)));
        let Some((manifest, durability)) = target else {
            return;
        };
        self.commit_with_resume_attempt(
            &manifest,
            &durability,
            None,
            WriteClass::Critical,
            |current, report| {
                if let Some(report) = report
                    .as_mut()
                    .filter(|report| report.outcome == AttemptOutcome::Started)
                {
                    report.outcome = AttemptOutcome::Settled;
                    let _ = current.program_resume.settle_on_input();
                }
            },
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportedAttempt {
    Started { pid: u32 },
    Failed(AttemptFailure),
}

pub fn attempt_failure_reason(failure: AttemptFailure) -> &'static str {
    match failure {
        AttemptFailure::NotFound => "not_found",
        AttemptFailure::NotExecutable => "not_executable",
        AttemptFailure::CwdMissing => "cwd_missing",
        AttemptFailure::HandoffInvalid => "handoff_invalid",
        AttemptFailure::ShellNotStarted => "shell_not_started",
    }
}

pub fn parse_attempt_failure(reason: &str) -> Option<AttemptFailure> {
    match reason {
        "not_found" => Some(AttemptFailure::NotFound),
        "not_executable" => Some(AttemptFailure::NotExecutable),
        "cwd_missing" => Some(AttemptFailure::CwdMissing),
        "handoff_invalid" => Some(AttemptFailure::HandoffInvalid),
        _ => None,
    }
}

pub(super) fn pane_origin(
    runtime: &crate::runtime::SessionRuntime,
    spawn_cwd: String,
    helper_dir: Option<String>,
) -> Option<crate::program_resume::PaneOrigin> {
    let process = runtime.process()?;
    Some(crate::program_resume::PaneOrigin {
        leader: ProcessStamp {
            pid: process.pid,
            started_at: process.started_at?,
        },
        process_session: runtime.process_session(),
        spawn_cwd,
        sandbox: None,
        helper_dir,
        #[cfg(windows)]
        job: runtime.pane_job(),
    })
}
