use std::sync::Mutex;
use std::time::{Duration, Instant};

use paneflow_config::schema::{PaneFlowConfig, ProgramResumeMode, ProgramResumeSettings};
use paneflow_host::host::{
    AttemptOutcome, ResumeAttemptReport, ResumeCandidate, ResumeRefusal, ResumeRequest,
};
use paneflow_program_resume::{AttemptId, RecordId, escape_for_display};

use crate::agent_launcher::TerminalAgent;
use crate::app::conversation_restore::RESUME_SPACING;
use crate::terminal::host_link::HostLinkEnd;
use crate::terminal::types::ShellQuoting;

pub(crate) const RESUME_OUTCOME_POLL: Duration = Duration::from_millis(250);
pub(crate) const RESUME_OUTCOME_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumePolicy {
    pub(crate) settings: ProgramResumeSettings,
    pub(crate) restore_conversations: bool,
}

impl ResumePolicy {
    pub(crate) fn from_config(config: &PaneFlowConfig) -> Self {
        Self {
            settings: config.program_resume_settings(),
            restore_conversations: config
                .agents
                .as_ref()
                .is_none_or(paneflow_config::schema::AgentsConfig::resolved_restore_conversations),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfferReason {
    Untrusted,
    Unsettled,
    AgentShape,
    AgentsDisabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumeCommand {
    pub(crate) record: RecordId,
    pub(crate) argv: Vec<String>,
    pub(crate) cwd: String,
}

impl ResumeCommand {
    fn of(candidate: &ResumeCandidate) -> Self {
        Self {
            record: candidate.record,
            argv: candidate.argv.clone(),
            cwd: candidate.cwd.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ResumeState {
    #[default]
    None,
    Resuming {
        command: ResumeCommand,
        attempt: Option<AttemptId>,
    },
    Offered {
        command: ResumeCommand,
        reason: OfferReason,
    },
    Blocked {
        command: ResumeCommand,
        reason: ResumeRefusal,
    },
    Failed {
        argv: Vec<String>,
        reason: String,
    },
}

pub(crate) fn agent_of(argv: &[String]) -> Option<TerminalAgent> {
    let program = argv.first()?;
    if !paneflow_config::schema::is_bare_program_name(program) {
        return None;
    }
    TerminalAgent::from_binary(program)
}

pub(crate) fn matches_native_argv(agent: TerminalAgent, argv: &[String]) -> bool {
    crate::agent_resume::runtime_resume_of(agent).is_some_and(|resume| {
        matches_resume_templates(resume, argv, |id| {
            crate::agent_resume::accepts_session_id(agent, id)
        })
    })
}

fn matches_resume_templates(
    resume: &paneflow_agent_config::RuntimeResume,
    argv: &[String],
    accepts_session_id: impl Fn(&str) -> bool,
) -> bool {
    resume.native_argv.iter().any(|template| {
        template.len() == argv.len()
            && template
                .iter()
                .zip(argv)
                .all(|(expected, element)| match *expected {
                    paneflow_agent_config::SESSION_ID_PLACEHOLDER => accepts_session_id(element),
                    paneflow_agent_config::ABSOLUTE_PATH_PLACEHOLDER => {
                        std::path::Path::new(element).is_absolute()
                    }
                    paneflow_agent_config::SESSION_DIR_PLACEHOLDER => {
                        is_session_dir(element, resume.session_dir_parent, &accepts_session_id)
                    }
                    literal => literal == element,
                })
    })
}

fn is_session_dir(
    element: &str,
    parent: &[&str],
    accepts_session_id: impl Fn(&str) -> bool,
) -> bool {
    let path = std::path::Path::new(element);
    if parent.is_empty() || !path.is_absolute() {
        return false;
    }
    let mut root_len = 0;
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => root_len += prefix.as_os_str().len(),
            std::path::Component::RootDir => root_len += 1,
            _ => break,
        }
    }
    let Some(rest) = element.get(root_len..) else {
        return false;
    };
    let names = rest.split(std::path::is_separator).collect::<Vec<_>>();
    if names.iter().any(|name| matches!(*name, "" | "." | "..")) {
        return false;
    }
    let Some((session_id, folders)) = names.split_last() else {
        return false;
    };
    folders.ends_with(parent) && accepts_session_id(session_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordedProgram {
    Program,
    AgentInDeclaredShape,
    AgentInOtherShape,
}

fn recorded_program(argv: &[String]) -> RecordedProgram {
    match agent_of(argv) {
        Some(agent) if matches_native_argv(agent, argv) => RecordedProgram::AgentInDeclaredShape,
        Some(_) => RecordedProgram::AgentInOtherShape,
        None => RecordedProgram::Program,
    }
}

pub(crate) fn restore_state(policy: &ResumePolicy, end: &HostLinkEnd) -> ResumeState {
    restore_state_for(policy, end, recorded_program)
}

fn restore_state_for(
    policy: &ResumePolicy,
    end: &HostLinkEnd,
    recorded_program: impl Fn(&[String]) -> RecordedProgram,
) -> ResumeState {
    if !policy.settings.mode.advertises() || !end.kind.lost_by_the_host() {
        return ResumeState::None;
    }
    let Some(candidate) = end.resume_candidate() else {
        return ResumeState::None;
    };
    let command = ResumeCommand::of(candidate);
    if let Some(reason) = candidate.blocked {
        return ResumeState::Blocked { command, reason };
    }
    let offer = |reason| ResumeState::Offered {
        command: ResumeCommand::of(candidate),
        reason,
    };
    if !candidate.settled {
        return offer(OfferReason::Unsettled);
    }
    let resumes = match recorded_program(&candidate.argv) {
        RecordedProgram::AgentInDeclaredShape | RecordedProgram::AgentInOtherShape
            if !policy.restore_conversations =>
        {
            return offer(OfferReason::AgentsDisabled);
        }
        RecordedProgram::AgentInDeclaredShape => true,
        RecordedProgram::AgentInOtherShape => return offer(OfferReason::AgentShape),
        RecordedProgram::Program => {
            policy.settings.mode == ProgramResumeMode::Auto
                || policy.settings.trusts(&candidate.argv)
        }
    };
    if resumes {
        ResumeState::Resuming {
            command,
            attempt: None,
        }
    } else {
        offer(OfferReason::Untrusted)
    }
}

impl ResumeState {
    pub(crate) fn restart_request(&self) -> Option<ResumeRequest> {
        match self {
            Self::Resuming {
                command,
                attempt: None,
            } => Some(ResumeRequest {
                record: Some(command.record),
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

    pub(crate) fn dismissed_record(&self) -> Option<RecordId> {
        match self {
            Self::Offered { command, .. } | Self::Blocked { command, .. } => Some(command.record),
            _ => None,
        }
    }

    pub(crate) fn after_attempt(self, report: Option<&ResumeAttemptReport>) -> Self {
        let Self::Resuming { command, attempt } = self else {
            return self;
        };
        let Some(report) = report else {
            return match attempt {
                Some(attempt) => Self::Resuming {
                    command,
                    attempt: Some(attempt),
                },
                None => Self::None,
            };
        };
        if attempt
            .as_ref()
            .is_some_and(|awaited| report.attempt.as_ref() != Some(awaited))
        {
            return Self::Resuming { command, attempt };
        }
        let reason = report.reason.clone().unwrap_or_default();
        match report.outcome {
            AttemptOutcome::Prepared => Self::Resuming {
                command,
                attempt: report.attempt.clone(),
            },
            AttemptOutcome::Started | AttemptOutcome::Settled => Self::None,
            AttemptOutcome::Failed if reason == ResumeRefusal::CwdMissing.reason() => {
                Self::Blocked {
                    command,
                    reason: ResumeRefusal::CwdMissing,
                }
            }
            AttemptOutcome::Failed => Self::Failed {
                argv: command.argv,
                reason,
            },
            AttemptOutcome::Refused => match refusal_named(&reason) {
                Some(refusal) if refusal.blocks_the_record() => Self::Blocked {
                    command,
                    reason: refusal,
                },
                Some(ResumeRefusal::Unsettled) => Self::Offered {
                    command,
                    reason: OfferReason::Unsettled,
                },
                Some(ResumeRefusal::UnknownRecord) => Self::None,
                _ => Self::Failed {
                    argv: command.argv,
                    reason,
                },
            },
        }
    }

    pub(crate) fn settled_outcome(&self, report: &ResumeAttemptReport) -> bool {
        self.awaited_attempt()
            .is_some_and(|awaited| report.attempt.as_ref() == Some(awaited))
            && report.outcome != AttemptOutcome::Prepared
    }

    pub(crate) fn banner_message(&self) -> Option<String> {
        match self {
            Self::None | Self::Resuming { .. } => None,
            Self::Offered { command, reason } => {
                let shown = display_argv(&command.argv);
                Some(match reason {
                    OfferReason::Untrusted => format!("Resume `{shown}`?"),
                    OfferReason::Unsettled => {
                        format!("Resume did not complete last time. Try `{shown}` again?")
                    }
                    OfferReason::AgentShape => format!(
                        "Resume `{shown}`? Paneflow does not recognize these agent arguments"
                    ),
                    OfferReason::AgentsDisabled => format!(
                        "Resume `{shown}`? Conversation restore is off, so it did not resume on its own"
                    ),
                })
            }
            Self::Blocked { command, reason } => Some(match reason {
                ResumeRefusal::CwdMissing => format!(
                    "Not resumed: `{}` no longer exists",
                    escape_for_display(&command.cwd)
                ),
                ResumeRefusal::ShellUnsupported => "This shell cannot resume programs".to_string(),
                ResumeRefusal::SandboxChanged => "Sandbox changed; not resumed".to_string(),
                ResumeRefusal::FirstProcess => {
                    "The program that started this pane cannot be resumed".to_string()
                }
                other => format!("Not resumed: {other}"),
            }),
            Self::Failed { argv, reason } => Some(format!(
                "Could not resume `{}`: {}",
                argv.first()
                    .map(|program| escape_for_display(program))
                    .unwrap_or_default(),
                failure_wording(reason)
            )),
        }
    }

    pub(crate) fn banner_detail(&self, home: Option<&std::path::Path>) -> Option<String> {
        match self {
            Self::Offered { command, .. } => Some(display_cwd(&command.cwd, home)),
            Self::None | Self::Resuming { .. } | Self::Blocked { .. } | Self::Failed { .. } => None,
        }
    }

    pub(crate) fn offers_resume(&self) -> bool {
        matches!(self, Self::Offered { .. })
    }
}

fn refusal_named(reason: &str) -> Option<ResumeRefusal> {
    [
        ResumeRefusal::CwdMissing,
        ResumeRefusal::ShellUnsupported,
        ResumeRefusal::SandboxChanged,
        ResumeRefusal::FirstProcess,
        ResumeRefusal::Unsettled,
        ResumeRefusal::UnknownRecord,
        ResumeRefusal::UnknownAttempt,
        ResumeRefusal::LauncherMissing,
        ResumeRefusal::InvalidCommand,
        ResumeRefusal::HandoffUnwritable,
        ResumeRefusal::NotInPane,
        ResumeRefusal::Elevated,
    ]
    .into_iter()
    .find(|refusal| refusal.reason() == reason)
}

pub(crate) fn failure_wording(reason: &str) -> String {
    match reason {
        "not_found" => "not found".to_string(),
        "not_executable" => "not executable".to_string(),
        "cwd_missing" => "its directory no longer exists".to_string(),
        "handoff_invalid" => "the resume file was invalid".to_string(),
        other => match refusal_named(other) {
            Some(refusal) => refusal.to_string(),
            None => escape_for_display(&other.replace('_', " ")),
        },
    }
}

pub(crate) fn display_cwd(cwd: &str, home: Option<&std::path::Path>) -> String {
    let path = std::path::Path::new(cwd);
    let relative = home
        .filter(|home| !home.as_os_str().is_empty())
        .and_then(|home| path.strip_prefix(home).ok());
    let shown = match relative {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.to_string_lossy()),
        None => cwd.to_string(),
    };
    escape_for_display(&shown)
}

pub(crate) fn display_element(element: &str) -> String {
    let escaped = escape_for_display(element);
    let plain = !escaped.is_empty()
        && escaped.chars().all(|character| {
            character.is_alphanumeric()
                || matches!(
                    character,
                    '/' | '.' | '_' | '-' | ':' | '=' | '@' | '+' | ','
                )
        });
    if plain {
        escaped
    } else {
        format!("'{}'", escaped.replace('\'', "'\\''"))
    }
}

pub(crate) fn display_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|element| display_element(element))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn launcher_input(
    quoting: ShellQuoting,
    launcher: &str,
    handoff: &str,
    reset_line: bool,
) -> Vec<u8> {
    let launcher_word = super::input::quote_path_for_shell(launcher, quoting);
    let handoff_word = super::input::quote_path_for_shell(handoff, quoting);
    let call = match quoting {
        ShellQuoting::PowerShell => format!("& {launcher_word} {handoff_word}"),
        ShellQuoting::Posix | ShellQuoting::Wsl | ShellQuoting::Cmd => {
            format!("{launcher_word} {handoff_word}")
        }
    };
    let mut bytes = Vec::new();
    if reset_line {
        bytes.extend_from_slice(crate::terminal::view::conversation::line_reset_for(quoting));
    }
    bytes.extend_from_slice(call.as_bytes());
    bytes.push(b'\r');
    bytes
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
