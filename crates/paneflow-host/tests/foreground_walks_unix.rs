#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::ProcessIdentity;
use paneflow_host::runtime_observer::{ForegroundCache, ForegroundRuntime};
use paneflow_host::work_counters::FOREGROUND_OBSERVATIONS;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const SCANS_OF_A_STABLE_JOB: usize = 60;
const LATE_PROGRAM: [&str; 2] = ["sleep", "1000"];

struct GrokJob {
    leader: Child,
    cache: ForegroundCache,
}

impl GrokJob {
    fn launching(script: &str) -> Self {
        let mut command = Command::new("bash");
        command
            .arg0("grok")
            .args(["-c", &format!("bash -c '{script}'; true")])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Self {
            leader: command.spawn().unwrap(),
            cache: ForegroundCache::default(),
        }
    }

    fn walks_of_one_scan(&mut self) -> u64 {
        let before = FOREGROUND_OBSERVATIONS.get();
        let pid = self.leader.id();
        let runtime = self.cache.observe(
            ProcessIdentity::capture(pid),
            Some(i32::try_from(pid).unwrap()),
            |_, name| name == "bash",
        );
        if let ForegroundRuntime::Observed(Some(observation)) = runtime {
            assert_eq!(observation.pid, pid, "the leader names the runtime");
        }
        FOREGROUND_OBSERVATIONS.get() - before
    }

    fn runs(&self, argv: &[&str]) -> bool {
        self.cache
            .commands()
            .iter()
            .any(|command| command.argv == argv)
    }

    fn scan_until_held_with(&mut self, argv: &[&str]) {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        while self.walks_of_one_scan() > 0 || !self.runs(argv) {
            assert!(
                Instant::now() < deadline,
                "no held observation ever listed {argv:?}: {:?}",
                self.cache.commands()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn walks_of_a_stable_job(&mut self) -> u64 {
        (0..SCANS_OF_A_STABLE_JOB)
            .map(|_| self.walks_of_one_scan())
            .sum()
    }

    fn release_the_script(&mut self) {
        self.leader
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"go\n")
            .unwrap();
    }
}

impl Drop for GrokJob {
    fn drop(&mut self) {
        let group = i32::try_from(self.leader.id()).unwrap();
        unsafe { libc::kill(-group, libc::SIGKILL) };
        let _ = self.leader.wait();
    }
}

#[test]
fn a_stable_job_is_not_walked_again_until_a_script_below_its_leader_starts_a_program() {
    for script in ["read -r _; exec sleep 1000", "read -r _; sleep 1000; true"] {
        let mut job = GrokJob::launching(script);
        job.scan_until_held_with(&["bash", "-c", script]);
        assert_eq!(job.walks_of_a_stable_job(), 0, "{script}: script waiting");

        job.release_the_script();
        job.scan_until_held_with(&LATE_PROGRAM);
        assert_eq!(job.walks_of_a_stable_job(), 0, "{script}: program running");
    }
}
