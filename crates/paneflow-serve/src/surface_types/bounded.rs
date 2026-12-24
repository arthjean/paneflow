use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};

use paneflow_host::protocol::{ERR_BUSY, ERR_DEADLINE};

use super::Registered;
use crate::registry::ServeError;

const RUNS_AT_ONCE: usize = 4;

struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(taken: &Arc<AtomicUsize>) -> Option<Self> {
        taken
            .try_update(Ordering::AcqRel, Ordering::Acquire, |running| {
                (running < RUNS_AT_ONCE).then_some(running + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(taken)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Registered {
    pub(crate) fn run<T: Send + 'static>(
        &self,
        what: &str,
        work: impl FnOnce() -> Result<T, ServeError> + Send + 'static,
        too_late: impl FnOnce(T) + Send + 'static,
    ) -> Result<T, ServeError> {
        let type_name = &self.described.name;
        let slot = Slot::take(&self.running).ok_or_else(|| ServeError {
            code: ERR_BUSY,
            message: format!(
                "the surface type {type_name} is still answering {RUNS_AT_ONCE} requests; {what} did not run"
            ),
            data: None,
        })?;
        let (answer, answered) = sync_channel(0);
        std::thread::Builder::new()
            .name("paneflow-serve-surface".into())
            .spawn(move || {
                let done = work();
                drop(slot);
                if let Err(unheard) = answer.send(done)
                    && let Ok(value) = unheard.0
                {
                    too_late(value);
                }
            })
            .map_err(|error| ServeError::internal(format!("{what} cannot run: {error}")))?;
        let deadline = self.driver.deadline();
        answered
            .recv_timeout(deadline)
            .unwrap_or_else(|missed| match missed {
                RecvTimeoutError::Timeout => Err(ServeError {
                    code: ERR_DEADLINE,
                    message: format!(
                        "the surface type {type_name} did not answer {what} within {} ms",
                        deadline.as_millis()
                    ),
                    data: Some(serde_json::json!({"reason": "timeout"})),
                }),
                RecvTimeoutError::Disconnected => Err(ServeError::internal(format!(
                    "the surface type {type_name} failed on {what}"
                ))),
            })
    }
}
