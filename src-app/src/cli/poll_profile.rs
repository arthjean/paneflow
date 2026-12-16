use std::time::Duration;

use paneflow_agent_config::delivery::{SUBMIT_START_POLL, SUBMIT_START_TIMEOUT};

const TRANSIENT_BACKOFF_GROWTH: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollProfile {
    pub flow_tick: Duration,
    pub flow_settle_floor: Duration,
    pub flow_settle_max: Duration,
    pub flow_timeout_unit: Duration,
    pub wait_poll: Duration,
    pub wait_timeout: Duration,
    pub idle_for: Duration,
    pub idle_slice: Duration,
    pub turn_poll: Duration,
    pub draw_poll: Duration,
    pub transient_backoff_first: Duration,
    pub transient_backoff_cap: Duration,
    pub submit_start_timeout: Duration,
    pub submit_start_poll: Duration,
    pub ask_wait: Duration,
}

impl Default for PollProfile {
    fn default() -> Self {
        Self {
            flow_tick: Duration::from_millis(500),
            flow_settle_floor: Duration::from_millis(1800),
            flow_settle_max: Duration::from_millis(8000),
            flow_timeout_unit: Duration::from_secs(1),
            wait_poll: Duration::from_millis(500),
            wait_timeout: Duration::from_secs(300),
            idle_for: Duration::from_millis(1000),
            idle_slice: Duration::from_millis(100),
            turn_poll: Duration::from_millis(250),
            draw_poll: Duration::from_millis(100),
            transient_backoff_first: Duration::from_millis(250),
            transient_backoff_cap: Duration::from_secs(2),
            submit_start_timeout: SUBMIT_START_TIMEOUT,
            submit_start_poll: SUBMIT_START_POLL,
            ask_wait: Duration::from_secs(20),
        }
    }
}

impl PollProfile {
    #[cfg(not(debug_assertions))]
    pub fn for_this_build() -> Self {
        Self::default()
    }

    #[cfg(debug_assertions)]
    pub fn for_this_build() -> Self {
        Self::default().with_test_overrides(|name| std::env::var(name).ok())
    }

    #[cfg(debug_assertions)]
    fn with_test_overrides(mut self, var: impl Fn(&str) -> Option<String>) -> Self {
        let millis = |name: &str| {
            var(name)
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_millis)
        };
        if let Some(timeout) = millis("PANEFLOW_TEST_SUBMIT_START_TIMEOUT_MS") {
            self.submit_start_timeout = timeout;
        }
        if let Some(wait) = millis("PANEFLOW_TEST_ASK_WAIT_MS") {
            self.ask_wait = wait;
        }
        self
    }

    pub fn transient_backoff(&self, attempt: u32) -> Duration {
        self.transient_backoff_first
            .saturating_mul(TRANSIENT_BACKOFF_GROWTH.saturating_pow(attempt))
            .min(self.transient_backoff_cap)
    }

    pub fn flow_timeout(&self, timeout_secs: u64) -> Duration {
        self.flow_timeout_unit
            .saturating_mul(u32::try_from(timeout_secs).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
impl PollProfile {
    pub(crate) fn short() -> Self {
        Self {
            flow_tick: Duration::from_millis(1),
            flow_settle_floor: Duration::from_millis(1),
            flow_settle_max: Duration::from_secs(3),
            flow_timeout_unit: Duration::from_millis(100),
            wait_poll: Duration::from_millis(1),
            idle_slice: Duration::from_millis(1),
            turn_poll: Duration::from_millis(1),
            draw_poll: Duration::from_millis(1),
            transient_backoff_first: Duration::from_millis(1),
            transient_backoff_cap: Duration::from_millis(1),
            submit_start_timeout: Duration::from_millis(5),
            submit_start_poll: Duration::from_millis(1),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_profile_keeps_every_cli_wait_constant() {
        assert_eq!(
            PollProfile::default(),
            PollProfile {
                flow_tick: Duration::from_millis(500),
                flow_settle_floor: Duration::from_millis(1800),
                flow_settle_max: Duration::from_millis(8000),
                flow_timeout_unit: Duration::from_secs(1),
                wait_poll: Duration::from_millis(500),
                wait_timeout: Duration::from_secs(300),
                idle_for: Duration::from_millis(1000),
                idle_slice: Duration::from_millis(100),
                turn_poll: Duration::from_millis(250),
                draw_poll: Duration::from_millis(100),
                transient_backoff_first: Duration::from_millis(250),
                transient_backoff_cap: Duration::from_secs(2),
                submit_start_timeout: Duration::from_secs(5),
                submit_start_poll: Duration::from_millis(60),
                ask_wait: Duration::from_secs(20),
            }
        );
        assert_eq!(
            PollProfile::default().flow_timeout(30),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn transient_backoff_spans_250_ms_to_2_s() {
        let profile = PollProfile::default();
        let delays: Vec<Duration> = (0..super::super::surface_read::TRANSIENT_RETRIES)
            .map(|attempt| profile.transient_backoff(attempt))
            .collect();
        assert_eq!(
            delays,
            [250, 1000, 2000].map(Duration::from_millis).to_vec()
        );
        assert_eq!(profile.transient_backoff(9), Duration::from_secs(2));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_reads_only_the_named_test_overrides() {
        let overridden = PollProfile::default().with_test_overrides(|name| match name {
            "PANEFLOW_TEST_SUBMIT_START_TIMEOUT_MS" => Some("150".to_string()),
            "PANEFLOW_TEST_ASK_WAIT_MS" => Some("900".to_string()),
            _ => Some("1".to_string()),
        });
        assert_eq!(
            overridden,
            PollProfile {
                submit_start_timeout: Duration::from_millis(150),
                ask_wait: Duration::from_millis(900),
                ..PollProfile::default()
            }
        );
        assert_eq!(
            PollProfile::default().with_test_overrides(|_| Some("soon".to_string())),
            PollProfile::default()
        );
    }
}
