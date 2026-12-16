use std::time::Duration;

pub const SHORTEST_PERIOD: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostTimings {
    pub control_idle_slice: Duration,
    pub follow_keepalive: Duration,
    pub launch_admission_deadline: Duration,
    pub launch_response_budget: Duration,
    pub stop_action_budget: Duration,
    pub checkpoint_admission_deadline: Duration,
    pub critical_write_deadline: Duration,
    pub final_drain_budget: Duration,
    pub root_exit_discovery_deadline: Duration,
    pub tail_release_grace: Duration,
    pub viewport_scan_interval: Duration,
    pub facts_refresh: Duration,
    pub owner_lock_wait: Duration,
    pub resume_exit_grace: Duration,
}

impl HostTimings {
    pub const DEFAULT: Self = Self {
        control_idle_slice: Duration::from_secs(30),
        follow_keepalive: Duration::from_secs(2),
        launch_admission_deadline: Duration::from_secs(5),
        launch_response_budget: Duration::from_secs(9),
        stop_action_budget: Duration::from_secs(5),
        checkpoint_admission_deadline: Duration::from_secs(5),
        critical_write_deadline: Duration::from_secs(5),
        final_drain_budget: Duration::from_secs(2),
        root_exit_discovery_deadline: Duration::from_secs(2),
        tail_release_grace: Duration::from_secs(1),
        viewport_scan_interval: Duration::from_millis(500),
        facts_refresh: Duration::from_secs(1),
        owner_lock_wait: Duration::from_millis(500),
        resume_exit_grace: Duration::from_secs(2),
    };

    pub fn control_idle_period(&self) -> Duration {
        paced(self.control_idle_slice)
    }

    pub fn keepalive_period(&self) -> Duration {
        paced(self.follow_keepalive)
    }

    pub fn scan_period(&self) -> Duration {
        paced(self.viewport_scan_interval)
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
            checkpoint_admission_deadline: Duration::ZERO,
            critical_write_deadline: Duration::ZERO,
            final_drain_budget: Duration::ZERO,
            root_exit_discovery_deadline: Duration::ZERO,
            tail_release_grace: Duration::ZERO,
            viewport_scan_interval: Duration::ZERO,
            facts_refresh: Duration::ZERO,
            owner_lock_wait: Duration::ZERO,
            resume_exit_grace: Duration::ZERO,
        }
    }

    #[test]
    fn the_default_timings_are_the_values_production_shipped_as_constants() {
        assert_eq!(
            HostTimings::default(),
            HostTimings {
                control_idle_slice: Duration::from_secs(30),
                follow_keepalive: Duration::from_secs(2),
                launch_admission_deadline: Duration::from_secs(5),
                launch_response_budget: Duration::from_secs(9),
                stop_action_budget: Duration::from_secs(5),
                checkpoint_admission_deadline: Duration::from_secs(5),
                critical_write_deadline: Duration::from_secs(5),
                final_drain_budget: Duration::from_secs(2),
                root_exit_discovery_deadline: Duration::from_secs(2),
                tail_release_grace: Duration::from_secs(1),
                viewport_scan_interval: Duration::from_millis(500),
                facts_refresh: Duration::from_secs(1),
                owner_lock_wait: Duration::from_millis(500),
                resume_exit_grace: Duration::from_millis(2_000),
            }
        );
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
}
