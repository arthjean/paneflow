use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub(super) struct Clock(Arc<dyn Fn() -> Duration + Send + Sync>);

impl Default for Clock {
    fn default() -> Self {
        Self(Arc::new(since_boot_asleep_included))
    }
}

impl Clock {
    #[cfg(test)]
    pub(super) fn reading(now: impl Fn() -> Duration + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    pub(super) fn now(&self) -> Duration {
        (self.0)()
    }

    pub(super) fn after(&self, wait: Duration) -> Deadline {
        Deadline {
            at: self.now().saturating_add(wait),
            clock: self.clone(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Deadline {
    at: Duration,
    clock: Clock,
}

impl Deadline {
    pub(super) fn left(&self) -> Duration {
        self.at.saturating_sub(self.clock.now())
    }

    pub(super) fn is_past(&self) -> bool {
        self.left().is_zero()
    }
}

#[cfg(windows)]
fn since_boot_asleep_included() -> Duration {
    let milliseconds = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    Duration::from_millis(milliseconds)
}

#[cfg(unix)]
fn since_boot_asleep_included() -> Duration {
    #[cfg(target_os = "macos")]
    const COUNTS_SLEEP: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(not(target_os = "macos"))]
    const COUNTS_SLEEP: libc::clockid_t = libc::CLOCK_BOOTTIME;
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(COUNTS_SLEEP, &mut time) } != 0 {
        return Duration::MAX;
    }
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_clock_of_a_link_reads_the_uptime_that_counts_sleep() {
        let uptime = || {
            let text = std::fs::read_to_string("/proc/uptime").unwrap();
            let seconds: f64 = text.split(' ').next().unwrap().parse().unwrap();
            Duration::from_secs_f64(seconds)
        };
        let hundredth = Duration::from_millis(10);
        let (before, read, after) = (uptime(), Clock::default().now(), uptime());
        assert!(
            before <= read + hundredth && read <= after + hundredth,
            "{before:?} {read:?} {after:?}"
        );
    }
}
