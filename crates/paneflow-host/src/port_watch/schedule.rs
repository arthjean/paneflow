use std::time::{Duration, Instant};

const FIRST_SWEEP: Duration = Duration::from_secs(1);
const SLOWEST_SWEEP: Duration = Duration::from_secs(300);
const LISTED_PORT_CHECK: Duration = Duration::from_secs(5);
const BUSY_HOLD: Duration = Duration::from_secs(60);
const SHORTEST_GAP: Duration = Duration::from_millis(250);
const FOLLOW_UPS: [Duration; 6] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
const FOLLOW_UP_COST_FACTOR: u32 = 50;
const SWEEP_COST_FACTOR: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    NoPane,
    Nothing,
    Ports,
}

#[derive(Debug)]
struct Sweeping {
    every: Duration,
    at: Instant,
    not_before: Instant,
}

#[derive(Debug, Default)]
pub(super) struct Schedule {
    sweeping: Option<Sweeping>,
    follow_ups: Vec<Instant>,
    check_at: Option<Instant>,
    not_before: Option<Instant>,
    busy_at: Option<Instant>,
}

fn paced(now: Instant, cost: Duration, gap: Duration, factor: u32) -> Instant {
    now + gap.max(cost.saturating_mul(factor)).min(SLOWEST_SWEEP)
}

impl Schedule {
    pub(super) fn activity(&mut self, now: Instant) {
        self.busy_at = Some(now);
        let sweeping = self.sweeping.get_or_insert(Sweeping {
            every: FIRST_SWEEP,
            at: now + FIRST_SWEEP,
            not_before: now,
        });
        sweeping.every = FIRST_SWEEP;
        sweeping.at = sweeping
            .at
            .min((now + FIRST_SWEEP).max(sweeping.not_before));
    }

    pub(super) fn process_change(&mut self, now: Instant) {
        self.activity(now);
        self.follow_ups = FOLLOW_UPS.iter().map(|after| now + *after).collect();
    }

    pub(super) fn next(&self) -> Option<Instant> {
        let sweep = self.sweeping.as_ref().map(|sweeping| sweeping.at);
        let follow_up = self.follow_ups.first().copied();
        let wanted = [sweep, follow_up, self.check_at]
            .into_iter()
            .flatten()
            .min()?;
        Some(self.not_before.map_or(wanted, |floor| wanted.max(floor)))
    }

    pub(super) fn look_is_due(&self, now: Instant) -> bool {
        let sweep = self.sweeping.as_ref().map(|sweeping| sweeping.at);
        [sweep, self.follow_ups.first().copied()]
            .into_iter()
            .flatten()
            .any(|at| at <= now)
    }

    pub(super) fn checked(&mut self, now: Instant, cost: Duration) {
        self.check_at = Some(paced(now, cost, LISTED_PORT_CHECK, SWEEP_COST_FACTOR));
    }

    pub(super) fn follows_a_change(&self, now: Instant) -> bool {
        self.follow_ups.first().is_some_and(|at| *at <= now)
    }

    pub(super) fn looked(&mut self, now: Instant, cost: Duration, found: Found) {
        self.follow_ups.retain(|at| *at > now);
        if found == Found::NoPane {
            *self = Self::default();
            return;
        }
        let paced = |gap, factor| paced(now, cost, gap, factor);
        self.check_at =
            (found == Found::Ports).then(|| paced(LISTED_PORT_CHECK, SWEEP_COST_FACTOR));
        let idle = self
            .busy_at
            .is_none_or(|busy_at| now.saturating_duration_since(busy_at) >= BUSY_HOLD);
        let every = match &self.sweeping {
            Some(sweeping) if idle => (sweeping.every * 2).min(SLOWEST_SWEEP),
            Some(sweeping) => sweeping.every,
            None => FIRST_SWEEP,
        };
        self.not_before = Some(paced(SHORTEST_GAP, FOLLOW_UP_COST_FACTOR));
        self.sweeping = Some(Sweeping {
            every,
            at: paced(every, SWEEP_COST_FACTOR),
            not_before: paced(FIRST_SWEEP, SWEEP_COST_FACTOR),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEAP: Duration = Duration::from_micros(100);

    fn looks_until(schedule: &mut Schedule, now: &mut Instant, end: Instant) -> usize {
        let mut looks = 0;
        while let Some(at) = schedule.next().filter(|at| *at <= end) {
            *now = at;
            schedule.looked(at, CHEAP, Found::Nothing);
            looks += 1;
        }
        looks
    }

    #[test]
    fn a_program_that_starts_is_looked_at_six_times_and_then_ever_less_often() {
        let start = Instant::now();
        let mut now = start;
        let mut schedule = Schedule::default();
        assert_eq!(schedule.next(), None);
        schedule.process_change(now);
        assert_eq!(schedule.next(), Some(start + Duration::from_millis(250)));
        assert!(schedule.follows_a_change(start + Duration::from_millis(250)));
        let busy = looks_until(&mut schedule, &mut now, start + Duration::from_secs(60));
        assert!((60..=70).contains(&busy), "{busy}");
        looks_until(&mut schedule, &mut now, start + Duration::from_secs(900));
        let idle = looks_until(&mut schedule, &mut now, start + Duration::from_secs(4500));
        assert!((11..=13).contains(&idle), "{idle} looks in an hour");
    }

    #[test]
    fn a_listed_port_is_checked_every_five_seconds_however_long_nothing_moves() {
        let start = Instant::now();
        let mut now = start;
        let mut schedule = Schedule::default();
        schedule.process_change(now);
        let mut looks = 0;
        while let Some(at) = schedule
            .next()
            .filter(|at| *at <= start + SLOWEST_SWEEP * 12)
        {
            assert!(at - now <= Duration::from_secs(5), "{:?}", at - now);
            now = at;
            if schedule.look_is_due(now) {
                schedule.looked(now, CHEAP, Found::Ports);
                looks += 1;
            } else {
                schedule.checked(now, CHEAP);
            }
        }
        assert!(now > start + SLOWEST_SWEEP * 11);
        assert!(looks < 100, "{looks}");
    }

    #[test]
    fn output_brings_the_first_pace_back() {
        let start = Instant::now();
        let mut now = start;
        let mut schedule = Schedule::default();
        schedule.process_change(now);
        looks_until(&mut schedule, &mut now, start + Duration::from_secs(3600));
        let quiet = now + Duration::from_secs(10);
        assert!(schedule.next().unwrap() > quiet + FIRST_SWEEP);
        schedule.activity(quiet);
        assert_eq!(schedule.next(), Some(quiet + FIRST_SWEEP));
    }

    #[test]
    fn a_costly_look_spaces_the_next_ones_however_busy_the_terminals_are() {
        let start = Instant::now();
        let cost = Duration::from_millis(100);
        let mut schedule = Schedule::default();
        schedule.process_change(start);
        schedule.looked(start, cost, Found::Nothing);
        schedule.activity(start);
        assert_eq!(schedule.next(), Some(start + cost * FOLLOW_UP_COST_FACTOR));
        schedule.follow_ups.clear();
        assert_eq!(schedule.next(), Some(start + cost * SWEEP_COST_FACTOR));
    }

    #[test]
    fn nothing_is_looked_at_while_no_program_runs() {
        let start = Instant::now();
        let mut schedule = Schedule::default();
        schedule.process_change(start);
        schedule.looked(start, CHEAP, Found::NoPane);
        assert_eq!(schedule.next(), None);
    }
}
