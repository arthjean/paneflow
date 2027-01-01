use std::sync::Mutex;
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::StartupStep;

const QUIET_START: Duration = Duration::from_secs(3);
pub const WAITING_FOR_THE_SERVER: &str = "Waiting for the server";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerBoot {
    NotStarted,
    Pending {
        since: Instant,
        step: Option<StartupStep>,
    },
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Waiting(&'static str),
    Failed(String),
}

static STATE: Mutex<WorkerBoot> = Mutex::new(WorkerBoot::NotStarted);

pub fn state() -> WorkerBoot {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn record(next: WorkerBoot) {
    *STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
}

fn reached(next: StartupStep) {
    if let WorkerBoot::Pending { step, .. } = &mut *STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        *step = Some(next);
    }
}

pub fn start_in_background() {
    record(WorkerBoot::Pending {
        since: Instant::now(),
        step: None,
    });
    let Some(home) = paneflow_home::paneflow_home() else {
        record(WorkerBoot::Failed(
            "no Paneflow state home resolved; set PANEFLOW_HOME".to_string(),
        ));
        return;
    };
    let controller = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            record(WorkerBoot::Failed(format!(
                "cannot locate the Paneflow executable: {error}"
            )));
            return;
        }
    };
    let check = crate::server_update::Check::begin();
    let spawned = std::thread::Builder::new()
        .name("paneflow-worker-bootstrap".into())
        .spawn(move || {
            check.run(&home, &controller, &reached);
            match paneflow_serve::bootstrap::ensure_worker_with(&home, |client| {
                crate::host_bootstrap::ensure_reporting(&home, &controller, client, &reached)
            }) {
                Ok(adoption) => {
                    log::info!(
                        "paneflow: worker {} {} for {} (pid {}, protocol {})",
                        adoption.identity.version,
                        if adoption.started {
                            "started"
                        } else {
                            "adopted"
                        },
                        home.display(),
                        adoption.identity.pid,
                        adoption.identity.protocol
                    );
                    record(WorkerBoot::Ready);
                    crate::server_update::tell_whether_the_server_is_out_of_date();
                }
                Err(error) => {
                    log::warn!("paneflow: worker bootstrap failed: {error}");
                    record(WorkerBoot::Failed(error.to_string()));
                }
            }
        });
    if let Err(error) = spawned {
        record(WorkerBoot::Failed(format!(
            "cannot start the worker bootstrap thread: {error}"
        )));
    }
}

pub fn retry() {
    start_in_background();
}

fn step_text(step: Option<StartupStep>) -> &'static str {
    match step {
        None | Some(StartupStep::AwaitingAnswer) => "The server has not answered yet.",
        Some(StartupStep::HeldElsewhere) => "The server is already being started or restarted.",
        Some(StartupStep::StoppingPrevious) => "The previous server is stopping.",
        Some(StartupStep::Starting) => "The server is starting.",
        Some(StartupStep::Restoring) => "The server is restoring your workspaces.",
    }
}

fn notice_at(boot: &WorkerBoot, now: Instant) -> Option<Notice> {
    match boot {
        WorkerBoot::Failed(error) => Some(Notice::Failed(error.clone())),
        WorkerBoot::Pending { since, step }
            if now.saturating_duration_since(*since) >= QUIET_START =>
        {
            Some(Notice::Waiting(step_text(*step)))
        }
        WorkerBoot::NotStarted | WorkerBoot::Pending { .. } | WorkerBoot::Ready => None,
    }
}

pub fn notice() -> Option<Notice> {
    notice_at(&state(), Instant::now())
}

fn is_out_of_reach_at(boot: &WorkerBoot, now: Instant) -> bool {
    match boot {
        WorkerBoot::Pending { since, step } => match step {
            None | Some(StartupStep::HeldElsewhere | StartupStep::Starting) => {
                now.saturating_duration_since(*since) >= QUIET_START
            }
            Some(_) => true,
        },
        WorkerBoot::NotStarted | WorkerBoot::Ready | WorkerBoot::Failed(_) => false,
    }
}

pub fn server_is_out_of_reach() -> bool {
    is_out_of_reach_at(&state(), Instant::now())
}

fn step_unless_stopping(boot: &WorkerBoot) -> Option<&'static str> {
    match boot {
        WorkerBoot::Pending { step, .. } if *step != Some(StartupStep::StoppingPrevious) => {
            Some(step_text(*step))
        }
        _ => None,
    }
}

pub fn step_of_a_server_not_stopping() -> Option<&'static str> {
    step_unless_stopping(&state())
}

#[cfg(test)]
pub(crate) fn fail_for_test(message: &str) {
    record(WorkerBoot::Failed(message.into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_named_at_once_and_a_wait_only_once_it_outlasts_a_normal_start() {
        let since = Instant::now();
        let pending = |step| WorkerBoot::Pending { since, step };
        let failed = WorkerBoot::Failed("the endpoint is already in use".to_string());
        assert_eq!(
            notice_at(&failed, since),
            Some(Notice::Failed("the endpoint is already in use".into()))
        );
        let steps = [
            None,
            Some(StartupStep::AwaitingAnswer),
            Some(StartupStep::HeldElsewhere),
            Some(StartupStep::StoppingPrevious),
            Some(StartupStep::Starting),
            Some(StartupStep::Restoring),
        ];
        for step in steps {
            let almost = since + QUIET_START - Duration::from_millis(1);
            assert_eq!(notice_at(&pending(step), almost), None);
            assert_eq!(
                notice_at(&pending(step), since + QUIET_START),
                Some(Notice::Waiting(step_text(step)))
            );
        }
        for step in steps {
            let normal_start = matches!(
                step,
                None | Some(StartupStep::HeldElsewhere | StartupStep::Starting)
            );
            assert_eq!(is_out_of_reach_at(&pending(step), since), !normal_start);
            assert!(is_out_of_reach_at(&pending(step), since + QUIET_START));
            assert_eq!(
                step_unless_stopping(&pending(step)),
                (step != Some(StartupStep::StoppingPrevious)).then(|| step_text(step))
            );
        }
        for quiet in [WorkerBoot::NotStarted, WorkerBoot::Ready] {
            assert_eq!(notice_at(&quiet, since + QUIET_START), None);
        }
    }
}
