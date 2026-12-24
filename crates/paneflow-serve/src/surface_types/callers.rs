use std::collections::{HashMap, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use paneflow_host::protocol::ERR_BUSY;

use super::live::event_too_late;
use crate::registry::ServeError;

const WAITING_AT_ONCE: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Asking {
    Call,
    Event,
}

type Key = (u64, Asking);

#[derive(Default)]
struct Lines {
    last: u64,
    waiting: HashMap<Key, VecDeque<u64>>,
}

#[derive(Default)]
pub(crate) struct Callers {
    lines: Mutex<Lines>,
    moved: Condvar,
}

impl Callers {
    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn join(&self, surface: u64, asking: Asking) -> Result<Caller<'_>, ServeError> {
        let key = (surface, asking);
        let mut lines = self.lines();
        let ticket = lines.last + 1;
        let line = lines.waiting.entry(key).or_default();
        if line.len() >= WAITING_AT_ONCE {
            return Err(ServeError {
                code: ERR_BUSY,
                message: format!(
                    "surface {surface} already has {WAITING_AT_ONCE} requests waiting; this one did not run"
                ),
                data: None,
            });
        }
        line.push_back(ticket);
        lines.last = ticket;
        Ok(Caller {
            callers: self,
            key,
            ticket,
        })
    }
}

pub(crate) struct Caller<'a> {
    callers: &'a Callers,
    key: Key,
    ticket: u64,
}

impl Caller<'_> {
    pub(crate) fn wait_for_its_turn(&self, until: Instant) -> Result<(), ServeError> {
        let behind = |lines: &mut Lines| {
            lines
                .waiting
                .get(&self.key)
                .is_some_and(|line| line.front() != Some(&self.ticket))
        };
        let left = until.saturating_duration_since(Instant::now());
        let (lines, waited) = self
            .callers
            .moved
            .wait_timeout_while(self.callers.lines(), left, behind)
            .unwrap_or_else(PoisonError::into_inner);
        drop(lines);
        if waited.timed_out() {
            return Err(event_too_late());
        }
        Ok(())
    }
}

impl Drop for Caller<'_> {
    fn drop(&mut self) {
        let mut lines = self.callers.lines();
        if let Some(line) = lines.waiting.get_mut(&self.key) {
            line.retain(|ticket| *ticket != self.ticket);
            if line.is_empty() {
                lines.waiting.remove(&self.key);
            }
        }
        drop(lines);
        self.callers.moved.notify_all();
    }
}
