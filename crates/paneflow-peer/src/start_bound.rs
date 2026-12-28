use std::time::Duration;

const MARGIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct StartBound(Duration);

impl StartBound {
    pub fn now() -> Option<Self> {
        unsettable_clock::now().map(Self)
    }

    pub fn is_after(&self, pid: u32, started_at: u64) -> bool {
        unsettable_clock::start_of(pid, started_at).is_some_and(|start| self.is_after_start(start))
    }

    fn is_after_start(&self, start: Duration) -> bool {
        start + MARGIN < self.0
    }
}

#[cfg(windows)]
mod unsettable_clock {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::Duration;

    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessTelemetryIdInformation,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::System::WindowsProgramming::QueryInterruptTime;

    const LONGEST_RECORD: usize = 128 * 1024;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Birth {
        pub(super) header_size: u32,
        pub(super) pid: u32,
        pub(super) start_key: u64,
        pub(super) wall_clock: u64,
        pub(super) since_boot: u64,
    }

    pub(super) fn now() -> Option<Duration> {
        let mut now = 0;
        unsafe { QueryInterruptTime(&mut now) };
        (now != 0).then(|| from_ticks(now))
    }

    pub(super) fn start_of(pid: u32, started_at: u64) -> Option<Duration> {
        start_told_by(&birth_of(pid)?, pid, started_at)
    }

    pub(super) fn start_told_by(birth: &Birth, pid: u32, started_at: u64) -> Option<Duration> {
        (birth.pid == pid && birth.wall_clock == started_at && birth.since_boot != 0)
            .then(|| from_ticks(birth.since_boot))
    }

    pub(super) fn birth_of(pid: u32) -> Option<Birth> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let process = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut record = vec![0u64; LONGEST_RECORD / size_of::<u64>()];
        let mut length = 0;
        let status = unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle(),
                ProcessTelemetryIdInformation,
                record.as_mut_ptr().cast(),
                LONGEST_RECORD as u32,
                &mut length,
            )
        };
        (status >= 0 && length as usize >= size_of::<Birth>())
            .then(|| unsafe { record.as_ptr().cast::<Birth>().read() })
    }

    fn from_ticks(ticks: u64) -> Duration {
        const PER_SECOND: u64 = 10_000_000;
        Duration::from_secs(ticks / PER_SECOND) + Duration::from_nanos(ticks % PER_SECOND * 100)
    }
}

#[cfg(target_os = "linux")]
mod unsettable_clock {
    use std::time::Duration;

    pub(super) fn now() -> Option<Duration> {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
            return None;
        }
        Some(Duration::new(
            u64::try_from(now.tv_sec).ok()?,
            u32::try_from(now.tv_nsec).ok()?,
        ))
    }

    pub(super) fn start_of(pid: u32, started_at: u64) -> Option<Duration> {
        if crate::process_start_time(pid) != Some(started_at) {
            return None;
        }
        let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
            .ok()
            .filter(|ticks| *ticks > 0)?;
        let nanos = u32::try_from(started_at % per_second * 1_000_000_000 / per_second).ok()?;
        Some(Duration::new(started_at / per_second, nanos))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod unsettable_clock {
    use std::time::Duration;

    pub(super) fn now() -> Option<Duration> {
        None
    }

    pub(super) fn start_of(_pid: u32, _started_at: u64) -> Option<Duration> {
        None
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    fn me() -> (u32, u64) {
        let pid = std::process::id();
        (pid, crate::process_start_time(pid).unwrap())
    }

    fn bound_after_my_start(seconds: f64) -> StartBound {
        let (pid, started_at) = me();
        let start = unsettable_clock::start_of(pid, started_at).unwrap();
        StartBound(start + Duration::from_secs_f64(seconds))
    }

    #[test]
    fn only_a_process_clearly_older_than_the_bound_is_before_it() {
        let (pid, started_at) = me();
        assert!(bound_after_my_start(1.5).is_after(pid, started_at));
        assert!(!bound_after_my_start(0.5).is_after(pid, started_at));
        assert!(!bound_after_my_start(0.0).is_after(pid, started_at));
    }

    #[test]
    fn a_process_born_after_the_bound_never_looks_older_however_late_it_is_read() {
        let bound = StartBound::now().unwrap();
        #[cfg(windows)]
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "120", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(unix)]
        let mut child = std::process::Command::new("sleep")
            .arg("120")
            .spawn()
            .unwrap();
        std::thread::sleep(MARGIN * 2);
        let started_at = crate::process_start_time(child.id()).unwrap();
        let looks_older = bound.is_after(child.id(), started_at);
        let is_dated = StartBound::now().unwrap().is_after(child.id(), started_at);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!looks_older);
        assert!(is_dated, "the start of the child was read");
    }

    #[test]
    fn a_pid_that_now_names_another_process_proves_nothing() {
        let (pid, started_at) = me();
        let bound = bound_after_my_start(3600.0);
        assert!(bound.is_after(pid, started_at));
        assert!(!bound.is_after(pid, started_at - 1));
        assert!(!bound.is_after(pid, started_at + 1));
        assert!(!bound.is_after(u32::MAX - 3, started_at));
    }

    #[cfg(windows)]
    #[test]
    fn a_process_born_while_the_wall_clock_was_moved_keeps_its_real_age() {
        const HOUR: u64 = 3600 * 10_000_000;
        let (pid, _) = me();
        let real = unsettable_clock::birth_of(pid).unwrap();
        for moved in [real.wall_clock - HOUR, real.wall_clock + HOUR] {
            let birth = unsettable_clock::Birth {
                wall_clock: moved,
                ..real
            };
            let start = unsettable_clock::start_told_by(&birth, pid, moved).unwrap();
            assert!(!bound_after_my_start(0.0).is_after_start(start));
            assert!(bound_after_my_start(1.5).is_after_start(start));
        }
    }
}
