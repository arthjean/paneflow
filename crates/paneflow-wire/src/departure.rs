use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Bell = Box<dyn Fn() + Send>;

#[derive(Default)]
struct Bells {
    left: bool,
    next: u64,
    waiting: BTreeMap<u64, Bell>,
}

#[derive(Default)]
pub struct Departure {
    bells: Mutex<Bells>,
}

#[must_use]
pub struct Watch {
    departure: Arc<Departure>,
    bell: u64,
}

thread_local! {
    static CALLER: RefCell<Option<Arc<Departure>>> = const { RefCell::new(None) };
}

struct Restore(Option<Arc<Departure>>);

impl Drop for Restore {
    fn drop(&mut self) {
        CALLER.set(self.0.take());
    }
}

impl Departure {
    fn lock(&self) -> MutexGuard<'_, Bells> {
        self.bells.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn has_left(&self) -> bool {
        self.lock().left
    }

    pub fn current() -> Option<Arc<Self>> {
        CALLER.with_borrow(Clone::clone)
    }

    pub fn while_present<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let bells = self.lock();
        (!bells.left).then(work)
    }

    pub fn leave(&self) {
        let waiting = {
            let mut bells = self.lock();
            bells.left = true;
            std::mem::take(&mut bells.waiting)
        };
        for ring in waiting.into_values() {
            ring();
        }
    }

    pub fn while_answering<T>(self: &Arc<Self>, answer: impl FnOnce() -> T) -> T {
        let _restore = Restore(CALLER.replace(Some(Arc::clone(self))));
        answer()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let bell = self.departure.lock().waiting.remove(&self.bell);
        drop(bell);
    }
}

pub fn caller_left() -> bool {
    Departure::current().is_some_and(|departure| departure.has_left())
}

pub fn when_the_caller_leaves(ring: impl Fn() + Send + 'static) -> Option<Watch> {
    let departure = Departure::current()?;
    let mut bells = departure.lock();
    if bells.left {
        drop(bells);
        ring();
        return None;
    }
    let bell = bells.next;
    bells.next += 1;
    bells.waiting.insert(bell, Box::new(ring));
    drop(bells);
    Some(Watch { departure, bell })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn a_wait_ends_when_its_caller_leaves_before_or_during_it() {
        let departure = Arc::new(Departure::default());
        let (rang, heard) = channel();
        let bell = |name: &'static str| {
            let rang = rang.clone();
            move || rang.send(name).unwrap()
        };
        assert!(when_the_caller_leaves(bell("nobody")).is_none());
        departure.while_answering(|| {
            assert_eq!(departure.while_present(|| "arrived"), Some("arrived"));
            let finished = when_the_caller_leaves(bell("finished"));
            drop(finished);
            let _waiting = when_the_caller_leaves(bell("waiting"));
            assert!(!caller_left());
            departure.leave();
            assert_eq!(departure.while_present(|| "departed"), None);
            assert!(caller_left());
            assert!(when_the_caller_leaves(bell("late")).is_none());
        });
        assert!(!caller_left());
        drop(rang);
        assert_eq!(heard.try_iter().collect::<Vec<_>>(), ["waiting", "late"]);
    }
}
