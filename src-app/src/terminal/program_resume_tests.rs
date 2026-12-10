use paneflow_config::schema::SessionGeneration;
use paneflow_host::host::{ResumeCandidate, ResumeRefusal, SessionReconnection};
use paneflow_program_resume::CwdSource;
use serde_json::json;

use super::*;

const RECORD: u64 = 7;
const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";

fn candidate(items: &[&str]) -> ResumeCandidate {
    ResumeCandidate {
        record: RecordId::from(RECORD),
        argv: items.iter().map(|item| (*item).to_string()).collect(),
        cwd: "/home/user/project".to_string(),
        cwd_source: CwdSource::Report,
        owner_pid: 4242,
        accepted_at_ms: 1,
        settled: true,
        blocked: None,
    }
}

fn lost_with(candidate: ResumeCandidate) -> HostLinkEnd {
    HostLinkEnd::from_reconnection(SessionReconnection::Lost, SessionGeneration::FIRST)
        .with_resume_candidate(Some(candidate))
}

fn policy(mode: &str) -> ResumePolicy {
    let config: PaneFlowConfig =
        serde_json::from_value(json!({"terminal": {"program_resume": {"mode": mode}}})).unwrap();
    ResumePolicy::from_config(&config)
}

fn requested_record(state: &ResumeState) -> Option<RecordId> {
    state.restart_request().and_then(|request| request.record)
}

#[test]
fn every_record_of_a_lost_session_goes_to_the_host_whatever_its_program_or_state() {
    for record in [
        candidate(&["htop"]),
        candidate(&["/opt/tools/htop", "-d", "5"]),
        candidate(&["pi", "--session", "abc_1", "--agent-dir", "/x"]),
        ResumeCandidate {
            settled: false,
            ..candidate(&["nvim"])
        },
        ResumeCandidate {
            blocked: Some(ResumeRefusal::DirGone),
            ..candidate(&["nvim"])
        },
    ] {
        for mode in ["on", "ask", "auto"] {
            let state = restore_state(policy(mode), &lost_with(record.clone()));
            assert_eq!(
                requested_record(&state),
                Some(RecordId::from(RECORD)),
                "{mode}: {record:?}"
            );
            assert!(state.yields_conversation());
        }
    }
}

#[test]
fn mode_off_or_a_session_the_user_ended_resumes_nothing() {
    assert_eq!(
        restore_state(policy("off"), &lost_with(candidate(&["htop"]))),
        ResumeState::None
    );
    let exited = HostLinkEnd::exited(0, None).with_resume_candidate(Some(candidate(&["htop"])));
    assert_eq!(restore_state(policy("on"), &exited), ResumeState::None);
    let empty = HostLinkEnd::from_reconnection(SessionReconnection::Lost, SessionGeneration::FIRST);
    assert_eq!(restore_state(policy("on"), &empty), ResumeState::None);
}

#[test]
fn resumes_are_paced_in_reservation_order_at_least_the_spacing_apart() {
    let pacer = ResumePacer::default();
    let now = Instant::now();
    let slots: Vec<Instant> = (0..4).map(|_| pacer.reserve(now)).collect();
    assert_eq!(slots[0], now);
    for pair in slots.windows(2) {
        assert_eq!(pair[1] - pair[0], RESUME_SPACING);
    }
    let later = slots[3] + RESUME_SPACING * 3;
    assert_eq!(pacer.reserve(later), later);
}

fn report(outcome: AttemptOutcome, attempt: Option<&str>) -> ResumeAttemptReport {
    ResumeAttemptReport {
        attempt: attempt.map(|attempt| AttemptId::parse(attempt).unwrap()),
        record: Some(RecordId::from(RECORD)),
        outcome,
        reason: None,
        program: None,
        pid: None,
    }
}

#[test]
fn an_attempt_moves_from_prepared_to_cleared_once_started() {
    let requested = restore_state(policy("on"), &lost_with(candidate(&["htop"])));
    let mut prepared_report = report(AttemptOutcome::Prepared, Some(ATTEMPT));
    let prepared = requested.after_attempt(Some(&prepared_report));
    assert_eq!(
        prepared.awaited_attempt(),
        Some(&AttemptId::parse(ATTEMPT).unwrap())
    );
    assert_eq!(prepared.restart_request(), None);
    assert!(!prepared.settled_outcome(&prepared_report));
    prepared_report.outcome = AttemptOutcome::Started;
    assert!(prepared.settled_outcome(&prepared_report));
    assert_eq!(
        prepared.after_attempt(Some(&prepared_report)),
        ResumeState::None
    );
}

#[test]
fn a_refused_or_failed_attempt_leaves_no_state_and_so_no_banner() {
    for outcome in [AttemptOutcome::Refused, AttemptOutcome::Failed] {
        let requested = restore_state(policy("on"), &lost_with(candidate(&["htop"])));
        let mut refused = report(outcome, None);
        refused.reason = Some("program_not_found".to_string());
        assert_eq!(requested.after_attempt(Some(&refused)), ResumeState::None);
    }
    let requested = restore_state(policy("on"), &lost_with(candidate(&["htop"])));
    assert_eq!(requested.after_attempt(None), ResumeState::None);
}

#[test]
fn a_report_for_another_attempt_never_clears_the_awaited_one() {
    let awaited = ResumeState::Resuming {
        record: RecordId::from(RECORD),
        attempt: Some(AttemptId::parse(ATTEMPT).unwrap()),
    };
    let other = report(
        AttemptOutcome::Started,
        Some("ffffffffffffffffffffffffffffffff"),
    );
    assert!(!awaited.settled_outcome(&other));
    assert_eq!(awaited.clone().after_attempt(Some(&other)), awaited);
    assert_eq!(awaited.clone().after_attempt(None), awaited);
}
