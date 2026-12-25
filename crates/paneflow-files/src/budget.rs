use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::problem::{Problem, Reason};

const MOST_COPIES: usize = 512;
const GUARANTEED: usize = 256 * 1024;
pub(crate) const WORKING: usize = 112 * 1024;
const SHARED: usize = 192 * 1024 * 1024;
const TIMES_WHAT_IT_LEAVES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoMemory {
    #[error(
        "the names and link targets of this copy take more memory than the server has left for copies; copy fewer files at once, or try again when other copies end"
    )]
    ForNames,
    #[error("{MOST_COPIES} copies already run or wait; try again when one ends")]
    ForAnotherCopy,
}

impl From<NoMemory> for Problem {
    fn from(refused: NoMemory) -> Self {
        Self::new(Reason::Busy, refused.to_string())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    pub copies: usize,
    pub bytes: usize,
}

#[derive(Debug, Default)]
struct Taken {
    copies: usize,
    bytes: usize,
    shared: usize,
}

#[derive(Debug, Default)]
pub struct Budget(Mutex<Taken>);

impl Budget {
    pub const TOTAL: usize = MOST_COPIES * GUARANTEED + SHARED;

    fn taken(&self) -> MutexGuard<'_, Taken> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn used(&self) -> Used {
        let taken = self.taken();
        Used {
            copies: taken.copies,
            bytes: taken.bytes,
        }
    }

    pub fn share(self: &Arc<Self>) -> Result<Share, NoMemory> {
        let mut taken = self.taken();
        if taken.copies >= MOST_COPIES {
            return Err(NoMemory::ForAnotherCopy);
        }
        taken.copies += 1;
        taken.bytes += WORKING;
        drop(taken);
        Ok(Share(Arc::new(Held {
            budget: Arc::clone(self),
            bytes: Mutex::new(WORKING),
        })))
    }
}

#[derive(Debug)]
struct Held {
    budget: Arc<Budget>,
    bytes: Mutex<usize>,
}

impl Held {
    fn bytes(&self) -> MutexGuard<'_, usize> {
        self.bytes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, bytes: usize) -> Result<(), NoMemory> {
        let mut held = self.bytes();
        let after = held.saturating_add(bytes);
        let beyond = after.saturating_sub(GUARANTEED);
        let more = beyond - held.saturating_sub(GUARANTEED);
        let mut taken = self.budget.taken();
        if more > 0 {
            let left = (SHARED - taken.shared)
                .checked_sub(more)
                .ok_or(NoMemory::ForNames)?;
            if beyond > left.saturating_mul(TIMES_WHAT_IT_LEAVES) {
                return Err(NoMemory::ForNames);
            }
            taken.shared += more;
        }
        taken.bytes += bytes;
        *held = after;
        Ok(())
    }

    fn give_back(&self, bytes: usize) {
        let mut held = self.bytes();
        let after = held.saturating_sub(bytes);
        let mut taken = self.budget.taken();
        taken.shared -= held.saturating_sub(GUARANTEED) - after.saturating_sub(GUARANTEED);
        taken.bytes -= *held - after;
        *held = after;
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.give_back(usize::MAX);
        self.budget.taken().copies -= 1;
    }
}

#[derive(Debug, Clone)]
pub struct Share(Arc<Held>);

impl Share {
    pub fn take(&self, bytes: usize) -> Result<(), NoMemory> {
        self.0.take(bytes)
    }

    pub(crate) fn give_back(&self, bytes: usize) {
        self.0.give_back(bytes);
    }

    pub(crate) fn make_room<T>(&self, items: &mut Vec<T>, more: usize) -> Result<(), NoMemory> {
        if items.capacity() - items.len() >= more {
            return Ok(());
        }
        let room = items.len() / 4 + more;
        let before = items.capacity() * size_of::<T>();
        self.take((items.len() + room) * size_of::<T>())?;
        items.reserve_exact(room);
        self.give_back(before);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_that_take_all_they_can_leave_the_next_one_its_share_and_a_part_of_the_rest() {
        let budget = Arc::new(Budget::default());
        let mut greedy = Vec::new();
        for _ in 1..MOST_COPIES {
            let share = budget.share().unwrap();
            while share.take(16 * 1024).is_ok() {}
            greedy.push(share);
            assert!(budget.used().bytes <= Budget::TOTAL);
            if greedy.len() == 3 {
                let honest = budget.share().unwrap();
                honest.take(2 * 1024 * 1024).unwrap();
            }
        }
        let last = budget.share().unwrap();
        last.take(GUARANTEED - WORKING).unwrap();
        assert_eq!(last.take(64 * 1024 * 1024), Err(NoMemory::ForNames));
        assert_eq!(
            budget.share().err(),
            Some(NoMemory::ForAnotherCopy),
            "{:?}",
            budget.used()
        );
        assert!(budget.used().bytes <= Budget::TOTAL);
        drop((greedy, last));
        assert_eq!(budget.used(), Used::default());
        assert_eq!(budget.taken().shared, 0);
    }

    #[test]
    fn what_is_given_back_can_be_taken_again() {
        let budget = Arc::new(Budget::default());
        let share = budget.share().unwrap();
        for _ in 0..10 {
            share.take(100 * 1024 * 1024).unwrap();
            share.give_back(100 * 1024 * 1024);
        }
        assert_eq!(
            budget.used(),
            Used {
                copies: 1,
                bytes: WORKING
            }
        );
        assert_eq!(budget.taken().shared, 0);
    }
}
