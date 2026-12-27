use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use super::{MAX_STORED, lock, show_error};
use crate::registry::ServeError;

const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Amounts {
    counted: u64,
    leaving: u64,
}

#[derive(Default)]
pub(super) struct Stored {
    amounts: Mutex<Amounts>,
    freed: Condvar,
}

pub(super) struct Space {
    stored: Arc<Stored>,
    size: u64,
    is_leaving: AtomicBool,
}

impl Space {
    pub(super) fn take(stored: &Arc<Stored>, size: u64, replaced: u64) -> Result<Self, ServeError> {
        let mut amounts = lock(&stored.amounts);
        amounts.counted = amounts
            .counted
            .checked_add(size)
            .filter(|total| total.saturating_sub(replaced) <= MAX_STORED)
            .ok_or_else(|| show_error("The viewers have no space left for another drop."))?;
        Ok(Self {
            stored: Arc::clone(stored),
            size,
            is_leaving: AtomicBool::new(false),
        })
    }

    pub(super) fn size(&self) -> u64 {
        self.size
    }

    pub(super) fn counted(&self) -> u64 {
        if self.is_leaving.load(Ordering::Acquire) {
            0
        } else {
            self.size
        }
    }

    pub(super) fn shorten(&mut self, size: u64) {
        let given_back = self.size - size;
        self.give_back(given_back);
        self.size = size;
    }

    pub(super) fn leave(&self) {
        let mut amounts = lock(&self.stored.amounts);
        if !self.is_leaving.swap(true, Ordering::AcqRel) {
            amounts.counted -= self.size;
            amounts.leaving += self.size;
        }
        drop(amounts);
        self.stored.freed.notify_all();
    }

    pub(super) fn wait_until_what_leaves_is_gone(
        &self,
        replaced: u64,
        is_wanted: &dyn Fn() -> bool,
    ) -> bool {
        let mut amounts = lock(&self.stored.amounts);
        loop {
            let held = amounts.counted + amounts.leaving;
            if amounts.leaving == 0 || held.saturating_sub(replaced) <= MAX_STORED {
                return true;
            }
            if !is_wanted() {
                return false;
            }
            amounts = self
                .stored
                .freed
                .wait_timeout(amounts, LOOK_AGAIN_AFTER)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn give_back(&self, size: u64) {
        let mut amounts = lock(&self.stored.amounts);
        if self.is_leaving.load(Ordering::Acquire) {
            amounts.leaving -= size;
        } else {
            amounts.counted -= size;
        }
        drop(amounts);
        self.stored.freed.notify_all();
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        self.give_back(self.size);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::mpsc;

    use super::*;

    #[test]
    fn what_arrives_waits_for_what_leaves_only_when_both_do_not_fit() {
        let stored = Arc::default();
        let first = Space::take(&stored, MAX_STORED, 0).unwrap();
        first.leave();
        first.leave();
        let next = Space::take(&stored, MAX_STORED, 0).unwrap();
        assert!(!next.wait_until_what_leaves_is_gone(MAX_STORED - 1, &|| false));
        assert!(next.wait_until_what_leaves_is_gone(MAX_STORED, &|| false));
        std::thread::scope(|scope| {
            let (looked, looks) = mpsc::channel();
            let waiting = scope
                .spawn(|| next.wait_until_what_leaves_is_gone(0, &move || looked.send(()).is_ok()));
            for _ in 0..3 {
                looks.recv().unwrap();
                assert!(!waiting.is_finished());
            }
            drop(first);
            assert!(waiting.join().unwrap());
        });
        assert!(Space::take(&stored, 1, 0).is_err());
        drop(next);
        Space::take(&stored, MAX_STORED, 0).unwrap();
    }

    #[test]
    fn a_shortened_space_gives_the_rest_back() {
        let stored = Arc::default();
        let mut space = Space::take(&stored, MAX_STORED, 0).unwrap();
        space.shorten(1);
        assert!(Space::take(&stored, MAX_STORED, 0).is_err());
        let rest = Space::take(&stored, MAX_STORED - 1, 0).unwrap();
        drop((space, rest));
        Space::take(&stored, MAX_STORED, 0).unwrap();
    }
}
