use std::time::Duration;

pub const SHORTEST_PERIOD: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostTimings {
    pub control_idle_slice: Duration,
    pub follow_keepalive: Duration,
    pub launch_admission_deadline: Duration,
    pub launch_response_budget: Duration,
    pub stop_action_budget: Duration,
    pub shutdown_budget: Duration,
    pub checkpoint_admission_deadline: Duration,
    pub critical_write_deadline: Duration,
    pub final_drain_budget: Duration,
    pub root_exit_discovery_deadline: Duration,
    pub tail_release_grace: Duration,
    pub viewport_scan_interval: Duration,
    pub facts_refresh: Duration,
    pub owner_lock_wait: Duration,
    pub resume_exit_grace: Duration,
    pub sleep_after: Duration,
    pub output_tail_bytes: usize,
}

impl HostTimings {
    pub const DEFAULT: Self = Self {
        control_idle_slice: Duration::from_secs(30),
        follow_keepalive: Duration::from_secs(2),
        launch_admission_deadline: Duration::from_secs(5),
        launch_response_budget: Duration::from_secs(9),
        stop_action_budget: Duration::from_secs(5),
        shutdown_budget: Duration::from_secs(60),
        checkpoint_admission_deadline: Duration::from_secs(5),
        critical_write_deadline: Duration::from_secs(5),
        final_drain_budget: Duration::from_secs(2),
        root_exit_discovery_deadline: Duration::from_secs(2),
        tail_release_grace: Duration::from_secs(1),
        viewport_scan_interval: Duration::from_millis(500),
        facts_refresh: Duration::from_secs(1),
        owner_lock_wait: Duration::from_millis(500),
        resume_exit_grace: Duration::from_secs(2),
        sleep_after: Duration::from_secs(60),
        output_tail_bytes: crate::protocol::MAX_OUTPUT_TAIL_BYTES,
    };

    pub fn control_idle_period(&self) -> Duration {
        paced(self.control_idle_slice)
    }

    pub fn keepalive_period(&self) -> Duration {
        paced(self.follow_keepalive)
    }

    pub(crate) fn launch_write_window(&self) -> Duration {
        self.launch_response_budget
            .max(self.critical_write_deadline)
    }

    pub(crate) fn stop_response_window(&self) -> Duration {
        self.launch_response_budget.max(self.stop_action_budget)
    }

    pub fn scan_period(&self) -> Duration {
        paced(self.viewport_scan_interval)
    }

    #[cfg(debug_assertions)]
    pub fn from_debug_environment() -> Self {
        Self::DEFAULT.with_test_overrides(|name| std::env::var(name).ok())
    }

    #[cfg(not(debug_assertions))]
    pub fn from_debug_environment() -> Self {
        Self::DEFAULT
    }

    #[cfg(debug_assertions)]
    fn with_test_overrides(mut self, lookup: impl Fn(&str) -> Option<String>) -> Self {
        for (field, value) in self.named_fields() {
            let millis = lookup(&format!("PANEFLOW_TEST_{field}_MS"))
                .and_then(|text| text.trim().parse::<u64>().ok());
            if let Some(millis) = millis {
                *value = Duration::from_millis(millis);
            }
        }
        self
    }

    #[cfg(debug_assertions)]
    fn named_fields(&mut self) -> [(&'static str, &mut Duration); 16] {
        let Self {
            control_idle_slice,
            follow_keepalive,
            launch_admission_deadline,
            launch_response_budget,
            stop_action_budget,
            shutdown_budget,
            checkpoint_admission_deadline,
            critical_write_deadline,
            final_drain_budget,
            root_exit_discovery_deadline,
            tail_release_grace,
            viewport_scan_interval,
            facts_refresh,
            owner_lock_wait,
            resume_exit_grace,
            sleep_after,
            output_tail_bytes: _,
        } = self;
        [
            ("CONTROL_IDLE_SLICE", control_idle_slice),
            ("FOLLOW_KEEPALIVE", follow_keepalive),
            ("LAUNCH_ADMISSION_DEADLINE", launch_admission_deadline),
            ("LAUNCH_RESPONSE_BUDGET", launch_response_budget),
            ("STOP_ACTION_BUDGET", stop_action_budget),
            ("SHUTDOWN_BUDGET", shutdown_budget),
            (
                "CHECKPOINT_ADMISSION_DEADLINE",
                checkpoint_admission_deadline,
            ),
            ("CRITICAL_WRITE_DEADLINE", critical_write_deadline),
            ("FINAL_DRAIN_BUDGET", final_drain_budget),
            ("ROOT_EXIT_DISCOVERY_DEADLINE", root_exit_discovery_deadline),
            ("TAIL_RELEASE_GRACE", tail_release_grace),
            ("VIEWPORT_SCAN_INTERVAL", viewport_scan_interval),
            ("FACTS_REFRESH", facts_refresh),
            ("OWNER_LOCK_WAIT", owner_lock_wait),
            ("RESUME_EXIT_GRACE", resume_exit_grace),
            ("SLEEP_AFTER", sleep_after),
        ]
    }
}

impl Default for HostTimings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn paced(period: Duration) -> Duration {
    period.max(SHORTEST_PERIOD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_zero() -> HostTimings {
        HostTimings {
            control_idle_slice: Duration::ZERO,
            follow_keepalive: Duration::ZERO,
            launch_admission_deadline: Duration::ZERO,
            launch_response_budget: Duration::ZERO,
            stop_action_budget: Duration::ZERO,
            shutdown_budget: Duration::ZERO,
            checkpoint_admission_deadline: Duration::ZERO,
            critical_write_deadline: Duration::ZERO,
            final_drain_budget: Duration::ZERO,
            root_exit_discovery_deadline: Duration::ZERO,
            tail_release_grace: Duration::ZERO,
            viewport_scan_interval: Duration::ZERO,
            facts_refresh: Duration::ZERO,
            owner_lock_wait: Duration::ZERO,
            resume_exit_grace: Duration::ZERO,
            sleep_after: Duration::ZERO,
            output_tail_bytes: 0,
        }
    }

    #[test]
    fn a_zero_interval_keepalive_or_idle_slice_still_paces_its_loop() {
        let zero = all_zero();
        assert_ne!(SHORTEST_PERIOD, Duration::ZERO);
        assert_eq!(zero.control_idle_period(), SHORTEST_PERIOD);
        assert_eq!(zero.keepalive_period(), SHORTEST_PERIOD);
        assert_eq!(zero.scan_period(), SHORTEST_PERIOD);
    }

    #[test]
    fn a_launch_and_a_stop_answer_before_their_client_gives_up() {
        let production = HostTimings::default();
        assert!(production.launch_response_budget < crate::protocol::REQUEST_DEADLINE);
        assert!(production.stop_response_window() < crate::protocol::REQUEST_DEADLINE);
        assert!(production.shutdown_budget * 2 < crate::protocol::SHUTDOWN_REPLY_WAIT);
    }

    #[test]
    fn a_period_above_the_floor_is_used_as_set() {
        let production = HostTimings::default();
        assert_eq!(
            production.control_idle_period(),
            production.control_idle_slice
        );
        assert_eq!(production.keepalive_period(), production.follow_keepalive);
        assert_eq!(production.scan_period(), production.viewport_scan_interval);
        let short = HostTimings {
            follow_keepalive: Duration::from_millis(50),
            ..all_zero()
        };
        assert_eq!(short.keepalive_period(), Duration::from_millis(50));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_takes_a_test_override_in_milliseconds_for_the_named_field_only() {
        let overridden = HostTimings::DEFAULT.with_test_overrides(|name| match name {
            "PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS" => Some("300".into()),
            "PANEFLOW_TEST_RESUME_EXIT_GRACE_MS" => Some("200".into()),
            _ => None,
        });
        assert_eq!(
            overridden,
            HostTimings {
                launch_response_budget: Duration::from_millis(300),
                resume_exit_grace: Duration::from_millis(200),
                ..HostTimings::DEFAULT
            }
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn every_field_answers_to_an_override_name_of_its_own() {
        let mut probe = HostTimings::DEFAULT;
        let names: Vec<String> = probe
            .named_fields()
            .iter()
            .map(|(field, _)| format!("PANEFLOW_TEST_{field}_MS"))
            .collect();
        let mut overridden = HostTimings::DEFAULT.with_test_overrides(|name| {
            names
                .iter()
                .position(|candidate| candidate == name)
                .map(|index| (index + 1).to_string())
        });
        let values: Vec<Duration> = overridden
            .named_fields()
            .into_iter()
            .map(|(_, value)| *value)
            .collect();
        let expected: Vec<Duration> = (1..=16).map(Duration::from_millis).collect();
        assert_eq!(values, expected);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_test_override_that_is_not_a_whole_number_of_milliseconds_keeps_the_default() {
        for text in ["", "fast", "-5", "1.5", "300ms"] {
            let overridden = HostTimings::DEFAULT.with_test_overrides(|name| {
                (name == "PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS").then(|| text.to_string())
            });
            assert_eq!(overridden, HostTimings::DEFAULT, "{text:?}");
        }
    }
}
