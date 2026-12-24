use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RetryKey {
    pub(crate) scope: String,
    pub(crate) method: String,
    pub(crate) key: String,
}

enum Entry<T> {
    Running,
    Answered {
        answer: Option<Arc<T>>,
        bytes: usize,
        at: Instant,
    },
}

impl<T> Entry<T> {
    fn bytes(&self) -> usize {
        match self {
            Self::Running => 0,
            Self::Answered { bytes, .. } => *bytes,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RetryLimits {
    pub(crate) lifetime: Duration,
    pub(crate) keys_per_client: usize,
    pub(crate) keys: usize,
    pub(crate) bytes_per_client: usize,
    pub(crate) bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotRun {
    TooManyKeys,
    AnswerNotKept,
}

pub(crate) struct RetryBook<T> {
    entries: Mutex<HashMap<RetryKey, Entry<T>>>,
    settled: Condvar,
    limits: RetryLimits,
}

struct FirstCall<'a, T> {
    book: &'a RetryBook<T>,
    key: RetryKey,
}

impl<T> Drop for FirstCall<'_, T> {
    fn drop(&mut self) {
        let mut entries = self.book.lock();
        if matches!(entries.get(&self.key), Some(Entry::Running)) {
            entries.remove(&self.key);
        }
        self.book.settled.notify_all();
    }
}

impl<T> RetryBook<T> {
    pub(crate) fn new(limits: RetryLimits) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            settled: Condvar::new(),
            limits,
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<RetryKey, Entry<T>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forget_expired(&self, entries: &mut HashMap<RetryKey, Entry<T>>) {
        entries.retain(|_, entry| match entry {
            Entry::Running => true,
            Entry::Answered { at, .. } => at.elapsed() < self.limits.lifetime,
        });
    }

    fn has_room(&self, entries: &HashMap<RetryKey, Entry<T>>, scope: &str) -> bool {
        entries.len() < self.limits.keys
            && entries.keys().filter(|key| key.scope == scope).count() < self.limits.keys_per_client
    }

    fn fits(&self, entries: &mut HashMap<RetryKey, Entry<T>>, scope: &str, bytes: usize) -> bool {
        let total: usize = entries.values().map(Entry::bytes).sum();
        let own: usize = entries
            .iter()
            .filter(|(key, _)| key.scope == scope)
            .map(|(_, entry)| entry.bytes())
            .sum();
        let excess = (total + bytes)
            .saturating_sub(self.limits.bytes)
            .max((own + bytes).saturating_sub(self.limits.bytes_per_client));
        if excess > own {
            return false;
        }
        let mut freed = 0;
        while freed < excess {
            let oldest = entries
                .iter_mut()
                .filter(|(key, _)| key.scope == scope)
                .filter_map(|(_, entry)| match entry {
                    Entry::Answered { answer, bytes, at } if *bytes > 0 => {
                        Some((*at, answer, bytes))
                    }
                    _ => None,
                })
                .min_by_key(|(at, ..)| *at);
            let Some((_, answer, bytes)) = oldest else {
                return false;
            };
            *answer = None;
            freed += std::mem::take(bytes);
        }
        true
    }

    pub(crate) fn once(
        &self,
        key: RetryKey,
        kept_bytes: impl FnOnce(&T) -> Option<usize>,
        run: impl FnOnce() -> T,
    ) -> Result<Arc<T>, NotRun> {
        let mut entries = self.lock();
        loop {
            self.forget_expired(&mut entries);
            match entries.get(&key) {
                Some(Entry::Answered { answer, .. }) => {
                    return answer.clone().ok_or(NotRun::AnswerNotKept);
                }
                Some(Entry::Running) => {
                    entries = self
                        .settled
                        .wait(entries)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                None => break,
            }
        }
        if !self.has_room(&entries, &key.scope) {
            return Err(NotRun::TooManyKeys);
        }
        entries.insert(key.clone(), Entry::Running);
        drop(entries);
        let first = FirstCall { book: self, key };
        let answer = Arc::new(run());
        if let Some(bytes) = kept_bytes(&answer) {
            let mut entries = self.lock();
            let fits = self.fits(&mut entries, &first.key.scope, bytes);
            entries.insert(
                first.key.clone(),
                Entry::Answered {
                    answer: fits.then(|| Arc::clone(&answer)),
                    bytes: if fits { bytes } else { 0 },
                    at: Instant::now(),
                },
            );
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn key(scope: &str, method: &str, key: &str) -> RetryKey {
        RetryKey {
            scope: scope.into(),
            method: method.into(),
            key: key.into(),
        }
    }

    type Book = RetryBook<Result<usize, String>>;

    fn limits(lifetime: Duration) -> RetryLimits {
        RetryLimits {
            lifetime,
            keys_per_client: 8,
            keys: 8,
            bytes_per_client: 100,
            bytes: 100,
        }
    }

    fn book(limits: RetryLimits) -> Book {
        RetryBook::new(limits)
    }

    fn successes(answer: &Result<usize, String>) -> Option<usize> {
        answer.is_ok().then_some(1)
    }

    const LONG: Duration = Duration::from_secs(3600);

    #[test]
    fn a_key_counts_for_one_client_and_one_method() {
        let book = book(limits(LONG));
        let runs = AtomicUsize::new(0);
        let call = |scope: &str, method: &str, name: &str| {
            (*book
                .once(key(scope, method, name), successes, || {
                    Ok(runs.fetch_add(1, Ordering::SeqCst))
                })
                .unwrap())
            .clone()
        };
        assert_eq!(call("a", "create", "k"), Ok(0));
        assert_eq!(call("a", "create", "k"), Ok(0));
        assert_eq!(call("b", "create", "k"), Ok(1));
        assert_eq!(call("a", "split", "k"), Ok(2));
        assert_eq!(call("a", "create", "l"), Ok(3));
        assert_eq!(call("b", "create", "k"), Ok(1));
    }

    #[test]
    fn a_call_that_failed_or_panicked_runs_again() {
        let book = book(limits(LONG));
        let once = |answer: Result<usize, String>| {
            (*book
                .once(key("a", "create", "k"), successes, || answer)
                .unwrap())
            .clone()
        };
        assert_eq!(once(Err("no".into())), Err("no".into()));
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            book.once(key("a", "create", "k"), successes, || {
                std::panic::resume_unwind(Box::new("on purpose"))
            })
        }));
        assert!(panicked.is_err());
        assert_eq!(once(Ok(1)), Ok(1));
        assert_eq!(once(Ok(2)), Ok(1));
    }

    #[test]
    fn a_repeat_during_the_first_call_waits_for_it_and_takes_over_when_it_fails() {
        for (first, repeated) in [(Ok(1), Ok(1)), (Err("no".to_owned()), Ok(2))] {
            let book = book(limits(LONG));
            let (started, running) = mpsc::channel();
            let (finish, finished) = mpsc::channel::<()>();
            std::thread::scope(|scope| {
                let book = &book;
                let expected = first.clone();
                let original = scope.spawn(move || {
                    (*book
                        .once(key("a", "create", "k"), successes, || {
                            started.send(()).unwrap();
                            finished.recv().unwrap();
                            first
                        })
                        .unwrap())
                    .clone()
                });
                running.recv().unwrap();
                let repeat = scope.spawn(|| {
                    (*book
                        .once(key("a", "create", "k"), successes, || Ok(2))
                        .unwrap())
                    .clone()
                });
                finish.send(()).unwrap();
                assert_eq!(original.join().unwrap(), expected);
                assert_eq!(repeat.join().unwrap(), repeated);
            });
        }
    }

    #[test]
    fn an_answer_past_its_lifetime_is_forgotten() {
        let book = book(limits(Duration::ZERO));
        for value in [1, 2] {
            let answer = book.once(key("a", "m", "k"), successes, || Ok(value));
            assert_eq!(*answer.unwrap(), Ok(value));
        }
    }

    #[test]
    fn a_full_client_or_a_full_server_runs_no_new_key_and_forgets_none() {
        let book = book(RetryLimits {
            keys_per_client: 2,
            keys: 3,
            ..limits(LONG)
        });
        let once = |scope: &str, name: &str, value: usize| {
            book.once(key(scope, "m", name), successes, || Ok(value))
                .map(|answer| (*answer).clone().unwrap())
        };
        assert_eq!(once("a", "one", 1), Ok(1));
        assert_eq!(once("b", "one", 2), Ok(2));
        assert_eq!(once("b", "two", 3), Ok(3));
        assert_eq!(once("b", "three", 9), Err(NotRun::TooManyKeys));
        assert_eq!(once("c", "one", 9), Err(NotRun::TooManyKeys));
        for (scope, name, value) in [("a", "one", 1), ("b", "one", 2), ("b", "two", 3)] {
            assert_eq!(once(scope, name, 9), Ok(value));
        }
    }

    #[test]
    fn answers_past_the_byte_limits_are_dropped_from_their_own_client_and_never_run_again() {
        let book = book(RetryLimits {
            bytes_per_client: 60,
            ..limits(LONG)
        });
        let once = |scope: &str, name: &str, bytes: usize| {
            book.once(key(scope, "m", name), |_| Some(bytes), || Ok(bytes))
                .map(|answer| (*answer).clone().unwrap())
        };
        assert_eq!(once("a", "one", 50), Ok(50));
        assert_eq!(once("b", "one", 40), Ok(40));
        assert_eq!(once("b", "two", 30), Ok(30));
        assert_eq!(once("c", "one", 40), Ok(40));
        assert_eq!(once("a", "one", 9), Ok(50));
        assert_eq!(once("b", "one", 9), Err(NotRun::AnswerNotKept));
        assert_eq!(once("b", "two", 9), Ok(30));
        assert_eq!(once("c", "one", 9), Err(NotRun::AnswerNotKept));
    }
}
