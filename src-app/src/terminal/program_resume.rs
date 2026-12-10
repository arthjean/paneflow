use std::sync::Mutex;
use std::time::{Duration, Instant};

use paneflow_config::schema::{PaneFlowConfig, ProgramResumeMode};
use paneflow_host::host::{AttemptOutcome, ResumeAttemptReport, ResumeRequest};
use paneflow_program_resume::{AttemptId, RecordId};

use crate::app::conversation_restore::RESUME_SPACING;
use crate::terminal::host_link::HostLinkEnd;

pub(crate) const RESUME_OUTCOME_POLL: Duration = Duration::from_millis(250);
pub(crate) const RESUME_OUTCOME_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResumePolicy {
    pub(crate) mode: ProgramResumeMode,
}

impl ResumePolicy {
    pub(crate) fn from_config(config: &PaneFlowConfig) -> Self {
        Self {
            mode: config.program_resume_settings().mode,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ResumeState {
    #[default]
    None,
    Resuming {
        record: RecordId,
        attempt: Option<AttemptId>,
    },
}

pub(crate) fn restore_state(policy: ResumePolicy, end: &HostLinkEnd) -> ResumeState {
    if !policy.mode.advertises() || !end.kind.lost_by_the_host() {
        return ResumeState::None;
    }
    end.resume_candidate()
        .map_or(ResumeState::None, |candidate| ResumeState::Resuming {
            record: candidate.record,
            attempt: None,
        })
}

impl ResumeState {
    pub(crate) fn restart_request(&self) -> Option<ResumeRequest> {
        match self {
            Self::Resuming {
                record,
                attempt: None,
            } => Some(ResumeRequest {
                record: Some(*record),
                ..ResumeRequest::default()
            }),
            _ => None,
        }
    }

    pub(crate) fn yields_conversation(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) fn awaited_attempt(&self) -> Option<&AttemptId> {
        match self {
            Self::Resuming {
                attempt: Some(attempt),
                ..
            } => Some(attempt),
            _ => None,
        }
    }

    pub(crate) fn after_attempt(self, report: Option<&ResumeAttemptReport>) -> Self {
        let Self::Resuming { record, attempt } = self else {
            return self;
        };
        let Some(report) = report else {
            return match attempt {
                Some(attempt) => Self::Resuming {
                    record,
                    attempt: Some(attempt),
                },
                None => Self::None,
            };
        };
        if attempt
            .as_ref()
            .is_some_and(|awaited| report.attempt.as_ref() != Some(awaited))
        {
            return Self::Resuming { record, attempt };
        }
        match (report.outcome, report.attempt.clone()) {
            (AttemptOutcome::Prepared, Some(attempt)) => Self::Resuming {
                record,
                attempt: Some(attempt),
            },
            _ => Self::None,
        }
    }

    pub(crate) fn settled_outcome(&self, report: &ResumeAttemptReport) -> bool {
        self.awaited_attempt()
            .is_some_and(|awaited| report.attempt.as_ref() == Some(awaited))
            && report.outcome != AttemptOutcome::Prepared
    }
}

#[derive(Debug, Default)]
pub(crate) struct ResumePacer {
    last: Mutex<Option<Instant>>,
}

impl ResumePacer {
    pub(crate) fn reserve(&self, now: Instant) -> Instant {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = match *last {
            Some(previous) if now < previous + RESUME_SPACING => previous + RESUME_SPACING,
            _ => now,
        };
        *last = Some(slot);
        slot
    }
}

pub(crate) fn resume_pacer() -> &'static ResumePacer {
    static PACER: std::sync::OnceLock<ResumePacer> = std::sync::OnceLock::new();
    PACER.get_or_init(ResumePacer::default)
}

#[cfg(test)]
#[path = "program_resume_tests.rs"]
mod tests;
