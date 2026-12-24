use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_host::protocol::{ERR_BUSY, ERR_DEADLINE};

use super::Registered;
use crate::registry::ServeError;

pub(super) const RUNS_AT_ONCE: usize = 4;

const WANTED_CHECK: Duration = Duration::from_millis(500);

pub(super) enum Waited<T> {
    Got(T),
    TooLong,
    Unwanted,
}

fn wait_for<S, T>(
    (state, freed): (&Mutex<S>, &Condvar),
    wanted: &dyn Fn() -> bool,
    until: Option<Instant>,
    take: impl Fn(&mut S) -> Option<T>,
) -> Waited<T> {
    loop {
        if !wanted() {
            return Waited::Unwanted;
        }
        let mut held = state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(taken) = take(&mut held) {
            return Waited::Got(taken);
        }
        let left = until.map_or(WANTED_CHECK, |until| {
            until.saturating_duration_since(Instant::now())
        });
        if left.is_zero() {
            return Waited::TooLong;
        }
        drop(
            freed
                .wait_timeout(held, left.min(WANTED_CHECK))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

#[derive(Default)]
pub(super) struct Present {
    surfaces: Mutex<HashSet<u64>>,
    freed: Condvar,
}

impl Present {
    fn enter_among(
        self: &Arc<Self>,
        surfaces: &mut HashSet<u64>,
        surface: u64,
    ) -> Option<Presence> {
        surfaces.insert(surface).then(|| Presence {
            among: Arc::clone(self),
            surface,
            ended: AtomicBool::new(false),
        })
    }

    pub(super) fn enter(self: &Arc<Self>, surface: u64) -> Option<Presence> {
        let mut surfaces = self.surfaces.lock().unwrap_or_else(PoisonError::into_inner);
        self.enter_among(&mut surfaces, surface)
    }

    pub(super) fn wait_to_enter(
        self: &Arc<Self>,
        surface: u64,
        wanted: &dyn Fn() -> bool,
        until: Option<Instant>,
    ) -> Waited<Presence> {
        wait_for((&self.surfaces, &self.freed), wanted, until, |surfaces| {
            self.enter_among(surfaces, surface)
        })
    }
}

pub(super) struct Presence {
    among: Arc<Present>,
    surface: u64,
    ended: AtomicBool,
}

impl Presence {
    pub(super) fn surface(&self) -> u64 {
        self.surface
    }

    pub(super) fn end(&self) {
        if !self.ended.swap(true, Ordering::AcqRel) {
            self.among
                .surfaces
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.surface);
            self.among.freed.notify_all();
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.end();
    }
}

pub(crate) struct Slots {
    at_once: usize,
    taken: Mutex<usize>,
    freed: Condvar,
}

impl Default for Slots {
    fn default() -> Self {
        Self::of(RUNS_AT_ONCE)
    }
}

impl Slots {
    pub(super) fn of(at_once: usize) -> Self {
        Self {
            at_once,
            taken: Mutex::default(),
            freed: Condvar::new(),
        }
    }

    fn taken(&self) -> MutexGuard<'_, usize> {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn take(self: &Arc<Self>) -> Option<Slot> {
        self.take_from(&mut self.taken())
    }

    fn take_from(self: &Arc<Self>, taken: &mut usize) -> Option<Slot> {
        (*taken < self.at_once).then(|| {
            *taken += 1;
            Slot(Arc::clone(self))
        })
    }

    pub(super) fn wait_for_one(
        self: &Arc<Self>,
        wanted: &dyn Fn() -> bool,
        until: Option<Instant>,
    ) -> Waited<Slot> {
        wait_for((&self.taken, &self.freed), wanted, until, |taken| {
            self.take_from(taken)
        })
    }
}

pub(super) struct Slot(Arc<Slots>);

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.taken() -= 1;
        self.0.freed.notify_all();
    }
}

impl Registered {
    pub(super) fn run_in<T: Send + 'static>(
        &self,
        slot: Option<Slot>,
        what: &str,
        work: impl FnOnce() -> Result<T, ServeError> + Send + 'static,
        too_late: impl FnOnce(T) + Send + 'static,
    ) -> Result<T, ServeError> {
        let type_name = &self.described.name;
        let slot = slot.ok_or_else(|| ServeError {
            code: ERR_BUSY,
            message: format!(
                "{what} did not run: {RUNS_AT_ONCE} others are still running on the surface type {type_name}"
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
