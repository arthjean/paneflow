use std::path::Path;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use paneflow_host::bootstrap::{IdleUpdate, StartupStep, started_before_the_update};

use crate::app::server_restart;
use crate::terminal::host_link::CLIENT_NAME;

struct State {
    checks: usize,
    kept_since_update_at_ms: Option<u64>,
}

static STATE: Mutex<State> = Mutex::new(State {
    checks: 0,
    kept_since_update_at_ms: None,
});
static CHECKED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Check(());

impl Check {
    pub fn begin() -> Self {
        state().checks += 1;
        Self(())
    }

    pub fn run(self, home: &Path, controller: &Path, report: &dyn Fn(StartupStep)) {
        let kept =
            match paneflow_bootstrap::host::update_idle(home, controller, CLIENT_NAME, report) {
                Ok(IdleUpdate::Replaced(adoption)) => {
                    let version = adoption.identity.version;
                    log::info!("paneflow: the idle server was updated to {version}");
                    server_restart::server_updated(version);
                    None
                }
                Ok(IdleUpdate::Kept {
                    updated_at_ms,
                    reason,
                }) => {
                    log::info!(
                        "paneflow: the server is out of date and was left running: {reason}"
                    );
                    Some(updated_at_ms)
                }
                Ok(IdleUpdate::Current | IdleUpdate::NoServer) => None,
                Err(error) => {
                    log::warn!("paneflow: the running server could not be checked: {error}");
                    None
                }
            };
        state().kept_since_update_at_ms = kept;
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        state().checks -= 1;
        CHECKED.notify_all();
    }
}

pub fn is_checking() -> bool {
    state().checks > 0
}

pub fn await_check() {
    drop(
        CHECKED
            .wait_while(state(), |state| state.checks > 0)
            .unwrap_or_else(PoisonError::into_inner),
    );
}

pub fn tell_whether_the_server_is_out_of_date() {
    let Some(updated_at_ms) = state().kept_since_update_at_ms else {
        return;
    };
    let outdated = paneflow_home::paneflow_home()
        .and_then(|home| paneflow_host::bootstrap::read_instance_record(&home))
        .is_some_and(|running| started_before_the_update(&running, updated_at_ms));
    if !outdated {
        state().kept_since_update_at_ms = None;
    }
    server_restart::server_out_of_date(outdated);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_connects_only_after_every_check_ended() {
        let first = Check::begin();
        let second = Check::begin();
        let endpoint = std::env::temp_dir().join("paneflow-no-server-here.sock");
        let held_back = |reason: &str| {
            let Err(refused) = crate::control_link::link(&endpoint) else {
                panic!("{reason}: the window connected");
            };
            assert!(refused.is_endpoint_absent(), "{reason}: {refused}");
            refused
                .to_string()
                .contains(crate::control_link::SERVER_CHECKED)
        };
        assert!(held_back("two checks run"));
        drop(first);
        assert!(held_back("one check still runs"));
        let waiting = std::thread::spawn(await_check);
        drop(second);
        waiting.join().unwrap();
        assert!(!is_checking());
    }
}
