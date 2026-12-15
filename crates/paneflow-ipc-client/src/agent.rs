use std::time::Duration;

use crate::ai_hook::EVENT_REORDER_TOLERANCE_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Thinking,
    WaitingForInput,
    Finished,
    Errored,
}

impl AgentState {
    pub fn wire_str(&self) -> &'static str {
        match self {
            AgentState::Thinking => "thinking",
            AgentState::WaitingForInput => "waiting_for_input",
            AgentState::Finished => "finished",
            AgentState::Errored => "errored",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "thinking" => Some(AgentState::Thinking),
            "waiting_for_input" => Some(AgentState::WaitingForInput),
            "finished" => Some(AgentState::Finished),
            "errored" => Some(AgentState::Errored),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, AgentState::Thinking | AgentState::WaitingForInput)
    }
}

const STATUS_CONTROL_C_EXIT: i32 = 0xC000_013Au32 as i32;

pub fn is_human_interruption_exit(exit_code: i32) -> bool {
    matches!(exit_code, 129 | 130 | 137 | 143 | STATUS_CONTROL_C_EXIT)
}

pub fn state_for_exit(exit_code: i32) -> AgentState {
    match exit_code {
        0 => AgentState::Finished,
        code if is_human_interruption_exit(code) => AgentState::Finished,
        _ => AgentState::Errored,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentStateSource {
    Terminal,
    SessionRegistry,
    Hook,
}

impl AgentStateSource {
    pub fn wire_str(&self) -> &'static str {
        match self {
            AgentStateSource::Terminal => "terminal",
            AgentStateSource::SessionRegistry => "session_registry",
            AgentStateSource::Hook => "hook",
        }
    }
}

pub const SOURCE_TAKEOVER_SILENCE: Duration = Duration::from_secs(20);

pub fn accepts_event(last: Option<u64>, incoming: Option<u64>) -> bool {
    match (last, incoming) {
        (Some(last), Some(incoming)) if incoming < last => {
            last - incoming > EVENT_REORDER_TOLERANCE_MS
        }
        _ => true,
    }
}

pub fn next_waiting_since<T: Copy>(
    prev: Option<(&AgentState, Option<T>)>,
    new_state: &AgentState,
    now: T,
) -> Option<T> {
    match new_state {
        AgentState::WaitingForInput => match prev {
            Some((AgentState::WaitingForInput, since @ Some(_))) => since,
            _ => Some(now),
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_order_frames_are_rejected_but_a_clock_jump_is_not() {
        assert!(accepts_event(None, Some(1_000)));
        assert!(accepts_event(Some(1_000), None));
        assert!(accepts_event(None, None));
        assert!(accepts_event(Some(1_000), Some(1_001)));
        assert!(accepts_event(Some(1_000), Some(1_000)));
        assert!(!accepts_event(Some(1_000), Some(999)));
        assert!(!accepts_event(
            Some(1_000_000),
            Some(1_000_000 - EVENT_REORDER_TOLERANCE_MS)
        ));
        assert!(accepts_event(
            Some(1_000_000),
            Some(1_000_000 - EVENT_REORDER_TOLERANCE_MS - 1)
        ));
    }

    #[test]
    fn waiting_since_stamps_on_entering_waiting_only() {
        use AgentState::*;
        let now = 1_000u64;
        assert_eq!(next_waiting_since(None, &WaitingForInput, now), Some(now));
        assert_eq!(
            next_waiting_since(Some((&Thinking, None)), &WaitingForInput, now),
            Some(now)
        );
        assert_eq!(
            next_waiting_since(Some((&WaitingForInput, Some(now))), &Thinking, now),
            None
        );
        assert_eq!(
            next_waiting_since(Some((&WaitingForInput, Some(now))), &Finished, now),
            None
        );
    }

    #[test]
    fn waiting_since_survives_renotification() {
        use AgentState::*;
        let first = 1_000u64;
        let later = first + 90_000;
        assert_eq!(
            next_waiting_since(
                Some((&WaitingForInput, Some(first))),
                &WaitingForInput,
                later
            ),
            Some(first)
        );
        assert_eq!(
            next_waiting_since(Some((&WaitingForInput, None)), &WaitingForInput, later),
            Some(later)
        );
    }

    #[test]
    fn wire_str_is_stable_for_every_state_and_source() {
        use AgentState::*;
        assert_eq!(Thinking.wire_str(), "thinking");
        assert_eq!(WaitingForInput.wire_str(), "waiting_for_input");
        assert_eq!(Finished.wire_str(), "finished");
        assert_eq!(Errored.wire_str(), "errored");
        for state in [Thinking, WaitingForInput, Finished, Errored] {
            assert_eq!(AgentState::parse(state.wire_str()), Some(state));
        }
        assert_eq!(AgentState::parse("idle"), None);
    }

    #[test]
    fn exit_zero_and_interrupts_finish_everything_else_errors() {
        use AgentState::*;
        assert_eq!(state_for_exit(0), Finished);
        assert_eq!(state_for_exit(130), Finished, "128+SIGINT (Ctrl+C)");
        assert_eq!(state_for_exit(129), Finished, "128+SIGHUP (pane closed)");
        assert_eq!(state_for_exit(143), Finished, "128+SIGTERM");
        assert_eq!(state_for_exit(137), Finished, "128+SIGKILL");
        assert_eq!(
            state_for_exit(0xC000_013Au32 as i32),
            Finished,
            "Windows STATUS_CONTROL_C_EXIT"
        );
        assert_eq!(state_for_exit(1), Errored);
        assert_eq!(state_for_exit(2), Errored);
        assert_eq!(state_for_exit(127), Errored, "command not found");
        assert_eq!(state_for_exit(139), Errored, "128+SIGSEGV is a crash");
        assert_eq!(state_for_exit(134), Errored, "128+SIGABRT is a crash");
        assert_eq!(state_for_exit(-1), Errored, "negative non-Ctrl+C code");
    }

    #[test]
    fn only_busy_states_hold_a_live_indicator() {
        assert!(AgentState::Thinking.is_busy());
        assert!(AgentState::WaitingForInput.is_busy());
        assert!(!AgentState::Finished.is_busy());
        assert!(!AgentState::Errored.is_busy());
    }
}
