use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

pub(crate) type Job = Box<dyn FnOnce() + Send>;

const IDLE_WORKER_LIFETIME: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallLimits {
    pub quick_beyond_one_each: usize,
    pub waiting_beyond_one_each: usize,
    pub answers_beyond_one_each: usize,
}

impl Default for CallLimits {
    fn default() -> Self {
        Self {
            quick_beyond_one_each: 64,
            waiting_beyond_one_each: 64,
            answers_beyond_one_each: 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Quick,
    Waiting,
    Answers,
    Ordered,
}

const KINDS: usize = 4;

struct Owner {
    running: usize,
    at_once: usize,
    queued: VecDeque<Job>,
}

struct Lane {
    beyond_one_each: usize,
    spare_in_use: usize,
    owners: BTreeMap<u64, Owner>,
    turns: VecDeque<u64>,
}

impl Lane {
    fn new(beyond_one_each: usize) -> Self {
        Self {
            beyond_one_each,
            spare_in_use: 0,
            owners: BTreeMap::new(),
            turns: VecDeque::new(),
        }
    }

    fn queue(&mut self, owner: u64, at_once: usize, job: Job) {
        let entry = self.owners.entry(owner).or_insert_with(|| Owner {
            running: 0,
            at_once,
            queued: VecDeque::new(),
        });
        if entry.queued.is_empty() {
            self.turns.push_back(owner);
        }
        entry.queued.push_back(job);
    }

    fn finished(&mut self, owner: u64) {
        let Some(entry) = self.owners.get_mut(&owner) else {
            return;
        };
        if entry.running > 1 {
            self.spare_in_use -= 1;
        }
        entry.running -= 1;
        if entry.running == 0 && entry.queued.is_empty() {
            self.owners.remove(&owner);
        }
    }

    fn next(&mut self) -> Option<(u64, Job)> {
        for _ in 0..self.turns.len() {
            let owner = self.turns.pop_front()?;
            let Some(entry) = self.owners.get_mut(&owner) else {
                continue;
            };
            let spare = entry.running > 0;
            let may_start = !spare
                || (entry.running < entry.at_once && self.spare_in_use < self.beyond_one_each);
            if !may_start {
                self.turns.push_back(owner);
                continue;
            }
            let Some(job) = entry.queued.pop_front() else {
                continue;
            };
            entry.running += 1;
            self.spare_in_use += usize::from(spare);
            if !entry.queued.is_empty() {
                self.turns.push_back(owner);
            }
            return Some((owner, job));
        }
        None
    }

    fn forget(&mut self, owner: u64) -> VecDeque<Job> {
        self.turns.retain(|queued| *queued != owner);
        let Some(entry) = self.owners.get_mut(&owner) else {
            return VecDeque::new();
        };
        let never_started = std::mem::take(&mut entry.queued);
        if entry.running == 0 {
            self.owners.remove(&owner);
        }
        never_started
    }
}

struct Hold {
    pool: Weak<Pool>,
    kind: Kind,
    owner: u64,
    released: AtomicBool,
}

#[derive(Clone)]
pub struct OrderHold(Arc<Hold>);

thread_local! {
    static HOLD: RefCell<Option<OrderHold>> = const { RefCell::new(None) };
}

impl OrderHold {
    pub fn current() -> Option<Self> {
        HOLD.with_borrow(Clone::clone)
            .filter(|hold| hold.0.kind == Kind::Ordered)
    }

    pub fn release(&self) {
        if self.0.released.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(pool) = self.0.pool.upgrade() {
            let mut state = pool.lock();
            state.lanes[self.0.kind as usize].finished(self.0.owner);
            state.start(self.0.kind);
            pool.staff(state);
        }
    }
}

pub fn step_aside() {
    let unordered =
        HOLD.with_borrow(|hold| hold.clone().filter(|hold| hold.0.kind != Kind::Ordered));
    if let Some(hold) = unordered {
        hold.release();
    }
}

impl std::fmt::Debug for OrderHold {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("OrderHold").finish_non_exhaustive()
    }
}

struct Started {
    kind: Kind,
    owner: u64,
    job: Job,
}

struct PoolState {
    lanes: [Lane; KINDS],
    ready: VecDeque<Started>,
    idle: usize,
    threads: usize,
}

impl PoolState {
    fn start(&mut self, kind: Kind) {
        while let Some((owner, job)) = self.lanes[kind as usize].next() {
            self.ready.push_back(Started { kind, owner, job });
        }
    }
}

pub(crate) struct Pool {
    state: Mutex<PoolState>,
    queued: Condvar,
}

impl Pool {
    pub(crate) fn new(limits: CallLimits) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PoolState {
                lanes: [
                    Lane::new(limits.quick_beyond_one_each),
                    Lane::new(limits.waiting_beyond_one_each),
                    Lane::new(limits.answers_beyond_one_each),
                    Lane::new(0),
                ],
                ready: VecDeque::new(),
                idle: 0,
                threads: 0,
            }),
            queued: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn execute(self: &Arc<Self>, kind: Kind, owner: u64, at_once: usize, job: Job) {
        let mut state = self.lock();
        state.lanes[kind as usize].queue(owner, at_once.max(1), job);
        state.start(kind);
        self.staff(state);
    }

    pub(crate) fn forget(&self, owner: u64) {
        let never_started: Vec<VecDeque<Job>> = self
            .lock()
            .lanes
            .iter_mut()
            .map(|lane| lane.forget(owner))
            .collect();
        drop(never_started);
    }

    fn staff<'a>(self: &'a Arc<Self>, mut state: MutexGuard<'a, PoolState>) {
        while state.ready.len() > state.idle {
            let pool = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("paneflow-api-pool".into())
                .spawn(move || pool.work());
            match spawned {
                Ok(_) => {
                    state.threads += 1;
                    state.idle += 1;
                }
                Err(error) => {
                    log::warn!("paneflow-wire: cannot start a pool thread: {error}");
                    if state.threads == 0
                        && let Some(started) = state.ready.pop_front()
                    {
                        drop(state);
                        self.run(started);
                        state = self.lock();
                        continue;
                    }
                    break;
                }
            }
        }
        drop(state);
        self.queued.notify_all();
    }

    fn run(self: &Arc<Self>, started: Started) {
        let Started { kind, owner, job } = started;
        let hold = OrderHold(Arc::new(Hold {
            pool: Arc::downgrade(self),
            kind,
            owner,
            released: AtomicBool::new(false),
        }));
        HOLD.set(Some(hold.clone()));
        if catch_unwind(AssertUnwindSafe(job)).is_err() {
            log::warn!("paneflow-wire: a pool job panicked");
        }
        HOLD.set(None);
        if hold.0.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut state = self.lock();
        state.lanes[kind as usize].finished(owner);
        state.start(kind);
    }

    fn work(self: &Arc<Self>) {
        let mut state = self.lock();
        loop {
            if let Some(started) = state.ready.pop_front() {
                state.idle -= 1;
                drop(state);
                self.run(started);
                state = self.lock();
                state.idle += 1;
                if state.ready.len() > state.idle {
                    self.staff(state);
                    state = self.lock();
                }
                continue;
            }
            let (woken, wait) = self
                .queued
                .wait_timeout(state, IDLE_WORKER_LIFETIME)
                .unwrap_or_else(PoisonError::into_inner);
            state = woken;
            if wait.timed_out() && state.ready.is_empty() {
                state.idle -= 1;
                state.threads -= 1;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Sender, channel};

    fn limits(waiting_beyond_one_each: usize) -> CallLimits {
        CallLimits {
            waiting_beyond_one_each,
            ..CallLimits::default()
        }
    }

    fn held(started: &Sender<u64>, owner: u64) -> (Sender<()>, Job) {
        let (release, released) = channel::<()>();
        let started = started.clone();
        let job = Box::new(move || {
            started.send(owner).unwrap();
            let _ = released.recv();
        });
        (release, job)
    }

    #[test]
    fn the_threads_of_every_owner_together_stay_within_the_limit_and_each_keeps_one() {
        let pool = Pool::new(limits(3));
        let (started, starts) = channel();
        let mut releases = Vec::new();
        for owner in 0..4 {
            for _ in 0..20 {
                let (release, job) = held(&started, owner);
                releases.push(release);
                pool.execute(Kind::Waiting, owner, 16, job);
            }
        }
        for _ in 0..7 {
            starts.recv().unwrap();
        }
        assert_eq!(pool.lock().threads, 7);
        assert!(starts.try_recv().is_err());

        let (release, job) = held(&started, 9);
        pool.execute(Kind::Quick, 0, 16, job);
        assert_eq!(starts.recv().unwrap(), 9);
        drop(release);

        for owner in 0..4 {
            pool.forget(owner);
        }
        drop(releases);
        while !pool.lock().lanes.iter().all(|lane| lane.owners.is_empty()) {
            std::thread::yield_now();
        }
        assert!(starts.try_recv().is_err());
        let state = pool.lock();
        assert!(state.lanes.iter().all(|lane| lane.spare_in_use == 0));
        assert!(state.lanes.iter().all(|lane| lane.turns.is_empty()));
    }

    #[test]
    fn a_free_place_goes_to_the_next_owner_and_not_to_the_one_with_the_longest_queue() {
        let pool = Pool::new(limits(1));
        let (started, starts) = channel();
        let mut releases = VecDeque::new();
        for owner in [1, 1, 1, 1, 2, 2] {
            let (release, job) = held(&started, owner);
            releases.push_back(release);
            pool.execute(Kind::Waiting, owner, 16, job);
        }
        let mut first: Vec<u64> = (0..3).map(|_| starts.recv().unwrap()).collect();
        first.sort_unstable();
        assert_eq!(first, [1, 1, 2]);
        for next in [1, 2, 1] {
            drop(releases.pop_front());
            assert_eq!(starts.recv().unwrap(), next);
        }
    }

    #[test]
    fn a_job_that_panics_gives_its_place_back_and_ordered_jobs_keep_their_order() {
        let pool = Pool::new(limits(0));
        pool.execute(
            Kind::Ordered,
            1,
            1,
            Box::new(|| std::panic::resume_unwind(Box::new(()))),
        );
        let (done, seen) = channel();
        for number in 0..50 {
            let done = done.clone();
            pool.execute(
                Kind::Ordered,
                1,
                1,
                Box::new(move || done.send(number).unwrap()),
            );
        }
        drop(done);
        assert_eq!(seen.iter().collect::<Vec<_>>(), (0..50).collect::<Vec<_>>());
    }
}
