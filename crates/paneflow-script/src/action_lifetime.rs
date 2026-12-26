use std::sync::{Mutex, PoisonError};
use std::task::Waker;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct ActionLifetime {
    deadline: Instant,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    cancelled: bool,
    wake: Option<Waker>,
}

impl ActionLifetime {
    pub fn new(limit: Duration) -> Self {
        Self {
            deadline: Instant::now() + limit,
            state: Mutex::default(),
        }
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn active(&self) -> bool {
        self.while_active(|| ()).is_some()
    }

    pub fn while_active<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        (!state.cancelled && !self.remaining().is_zero()).then(work)
    }

    pub fn cancel(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.cancelled = true;
            state.wake.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub(crate) fn watch(&self, waker: &Waker) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.cancelled || self.remaining().is_zero() {
            return false;
        }
        state.wake = Some(waker.clone());
        true
    }
}
