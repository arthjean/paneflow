use paneflow_host::SessionSummary;
use paneflow_host::host::{AttemptOutcome, ResumeAttemptReport};
use paneflow_program_resume::AttemptPhase;

pub fn accepted_resume(restarted: &SessionSummary) -> ResumeAttemptReport {
    let attempt = restarted
        .resume_attempt
        .clone()
        .expect("the restart names its attempt");
    let expected = match attempt.outcome {
        AttemptOutcome::Prepared => Some(AttemptPhase::Prepared),
        AttemptOutcome::Started => Some(AttemptPhase::Started),
        AttemptOutcome::Settled => None,
        AttemptOutcome::Failed | AttemptOutcome::Refused => {
            panic!("the restart did not resume its record: {attempt:?}")
        }
    };
    let store = &restarted.manifest.program_resume;
    let held = store
        .records()
        .iter()
        .find_map(|record| record.attempt.as_ref())
        .map(|attempt| attempt.phase);
    assert_eq!(held, expected, "{attempt:?} beside {store:?}");
    assert_eq!(attempt.reason, None, "{attempt:?}");
    assert!(attempt.attempt.is_some(), "{attempt:?}");
    attempt
}
