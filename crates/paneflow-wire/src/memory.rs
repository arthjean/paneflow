use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use serde_json::{Map, Value};

use crate::bytes::{SHARED_WINDOWS, StreamMemory};
use crate::departure;

const MIB: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadLimits {
    pub at_once: usize,
    pub largest: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryLimits {
    pub unread_requests: usize,
    pub unread_first_requests: usize,
    pub unread_requests_always_granted: usize,
    pub payload_always_granted: usize,
    pub payloads: PayloadLimits,
    pub payloads_that_wait_for_someone: PayloadLimits,
    pub payloads_someone_waits_for: PayloadLimits,
    pub stream_windows: usize,
}

impl Default for MemoryLimits {
    fn default() -> Self {
        Self {
            unread_requests: 64 * MIB,
            unread_first_requests: 64 * MIB,
            unread_requests_always_granted: 64 * 1024,
            payload_always_granted: 64 * 1024,
            payloads: PayloadLimits {
                at_once: 64 * MIB,
                largest: 32 * MIB,
            },
            payloads_that_wait_for_someone: PayloadLimits {
                at_once: 128 * MIB,
                largest: 32 * MIB,
            },
            payloads_someone_waits_for: PayloadLimits {
                at_once: 32 * MIB,
                largest: 32 * MIB,
            },
            stream_windows: SHARED_WINDOWS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waits {
    ForNobody,
    ForSomeone,
    IsWaitedFor,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Memory {
    pub(crate) limits: MemoryLimits,
    pub(crate) unread: Arc<Unread>,
    payloads: Arc<Payloads>,
    waiting_for_someone: Arc<Payloads>,
    waited_for: Arc<Payloads>,
    pub(crate) streams: Arc<StreamMemory>,
    owners: AtomicU64,
}

impl Memory {
    pub(crate) fn new(limits: MemoryLimits) -> Self {
        Self {
            limits,
            unread: Arc::new(Unread::new(
                limits.unread_requests,
                limits.unread_first_requests,
            )),
            payloads: Payloads::new(limits.payloads),
            waiting_for_someone: Payloads::new(limits.payloads_that_wait_for_someone),
            waited_for: Payloads::new(limits.payloads_someone_waits_for),
            streams: StreamMemory::new(limits.stream_windows),
            owners: AtomicU64::new(0),
        }
    }

    pub(crate) fn room_for_a_body(&self, bytes: usize) -> Body {
        let bytes = bytes.saturating_sub(self.limits.unread_requests_always_granted);
        let turn: Arc<Turn> = Arc::default();
        let waiter: Arc<dyn Wake> = Arc::clone(&turn) as Arc<dyn Wake>;
        let mut ticket = None;
        while bytes > 0
            && !self
                .unread
                .take(bytes, Share::First, &mut ticket, &Arc::downgrade(&waiter))
        {
            turn.wait();
        }
        self.unread.wake_next();
        Body {
            unread: Arc::clone(&self.unread),
            bytes,
        }
    }

    pub(crate) fn new_owner(&self) -> u64 {
        self.owners.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn unfold(
        &self,
        owner: u64,
        waits: Waits,
        cost: usize,
    ) -> Result<Option<Unfolding>, NotUnfolded> {
        if cost <= self.limits.payload_always_granted {
            return Ok(None);
        }
        let payloads = match waits {
            Waits::ForNobody => &self.payloads,
            Waits::ForSomeone => &self.waiting_for_someone,
            Waits::IsWaitedFor => &self.waited_for,
        };
        payloads.enter(owner, cost).map(Some)
    }
}

pub(crate) trait Wake: Send + Sync {
    fn wake(&self);
}

#[derive(Default)]
struct Turn {
    came: Mutex<bool>,
    changed: Condvar,
}

impl Wake for Turn {
    fn wake(&self) {
        *lock(&self.came) = true;
        self.changed.notify_all();
    }
}

impl Turn {
    fn wait(&self) {
        let mut came = lock(&self.came);
        while !std::mem::take(&mut *came) {
            came = self
                .changed
                .wait(came)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

pub(crate) struct Body {
    unread: Arc<Unread>,
    bytes: usize,
}

impl Drop for Body {
    fn drop(&mut self) {
        self.unread.give_back(self.bytes);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Share {
    First,
    Ahead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket {
    share: Share,
    number: u64,
}

type Turns = VecDeque<(u64, Weak<dyn Wake>)>;

#[derive(Default)]
struct UnreadState {
    granted: usize,
    next_ticket: u64,
    first: Turns,
    ahead: Turns,
}

impl UnreadState {
    fn turns(&mut self, share: Share) -> &mut Turns {
        match share {
            Share::First => &mut self.first,
            Share::Ahead => &mut self.ahead,
        }
    }
}

pub(crate) struct Unread {
    ahead: usize,
    total: usize,
    state: Mutex<UnreadState>,
}

impl Unread {
    fn new(ahead: usize, first: usize) -> Self {
        Self {
            ahead,
            total: ahead + first,
            state: Mutex::default(),
        }
    }

    pub(crate) fn take(
        &self,
        bytes: usize,
        share: Share,
        ticket: &mut Option<Ticket>,
        waiter: &Weak<dyn Wake>,
    ) -> bool {
        let mut state = lock(&self.state);
        if let Some(held) = ticket.take_if(|held| held.share != share) {
            state
                .turns(held.share)
                .retain(|(queued, _)| *queued != held.number);
        }
        let limit = match share {
            Share::First => self.total,
            Share::Ahead => self.ahead,
        };
        let fits = state.granted == 0 || state.granted + bytes <= limit;
        let turns = state.turns(share);
        let is_next = match *ticket {
            Some(ticket) => turns
                .front()
                .is_some_and(|(first, _)| *first == ticket.number),
            None => turns.is_empty(),
        };
        if fits && is_next {
            if ticket.take().is_some() {
                turns.pop_front();
            }
            state.granted += bytes;
            return true;
        }
        if ticket.is_none() {
            let number = state.next_ticket;
            state.next_ticket += 1;
            state.turns(share).push_back((number, Weak::clone(waiter)));
            *ticket = Some(Ticket { share, number });
        }
        false
    }

    pub(crate) fn leave(&self, ticket: Option<Ticket>) {
        if let Some(ticket) = ticket {
            lock(&self.state)
                .turns(ticket.share)
                .retain(|(queued, _)| *queued != ticket.number);
        }
        self.wake_next();
    }

    pub(crate) fn give_back(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        lock(&self.state).granted -= bytes;
        self.wake_next();
    }

    pub(crate) fn wake_next(&self) {
        let next = {
            let state = lock(&self.state);
            [&state.first, &state.ahead]
                .map(|turns| turns.front().and_then(|(_, waiter)| waiter.upgrade()))
        };
        for next in next.into_iter().flatten() {
            next.wake();
        }
    }
}

#[derive(Default)]
struct PayloadsState {
    granted: usize,
    owners: HashSet<u64>,
    next_ticket: u64,
    queue: VecDeque<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotUnfolded {
    TooLarge { largest: usize },
    CallerLeft,
}

struct Payloads {
    limits: PayloadLimits,
    state: Mutex<PayloadsState>,
    changed: Condvar,
}

pub(crate) struct Unfolding {
    payloads: Arc<Payloads>,
    owner: u64,
    cost: usize,
}

impl Payloads {
    fn new(limits: PayloadLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            state: Mutex::default(),
            changed: Condvar::new(),
        })
    }

    fn enter(self: &Arc<Self>, owner: u64, cost: usize) -> Result<Unfolding, NotUnfolded> {
        if cost > self.limits.largest {
            return Err(NotUnfolded::TooLarge {
                largest: self.limits.largest,
            });
        }
        let left = Arc::clone(self);
        let _watch = departure::when_the_caller_leaves(move || {
            drop(lock(&left.state));
            left.changed.notify_all();
        });
        let wait = |state| {
            self.changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner)
        };
        let mut state = lock(&self.state);
        while !state.owners.insert(owner) {
            if departure::caller_left() {
                return Err(NotUnfolded::CallerLeft);
            }
            state = wait(state);
        }
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.queue.push_back(ticket);
        while state.queue.front() != Some(&ticket)
            || (state.granted > 0 && state.granted + cost > self.limits.at_once)
        {
            if departure::caller_left() {
                state.queue.retain(|queued| *queued != ticket);
                state.owners.remove(&owner);
                drop(state);
                self.changed.notify_all();
                return Err(NotUnfolded::CallerLeft);
            }
            state = wait(state);
        }
        state.queue.pop_front();
        state.granted += cost;
        drop(state);
        self.changed.notify_all();
        Ok(Unfolding {
            payloads: Arc::clone(self),
            owner,
            cost,
        })
    }
}

impl Drop for Unfolding {
    fn drop(&mut self) {
        let mut state = lock(&self.payloads.state);
        state.granted -= self.cost;
        state.owners.remove(&self.owner);
        drop(state);
        self.payloads.changed.notify_all();
    }
}

const NAMED_VALUE: usize = size_of::<String>() + size_of::<Value>();
const MAPS_ARE_TREES: bool =
    size_of::<Map<String, Value>>() == size_of::<BTreeMap<String, Value>>();
const TREE_NODE_ENTRIES: usize = 11;
const FEWEST_TREE_NODE_ENTRIES: usize = 5;
const TREE_NODE: usize =
    TREE_NODE_ENTRIES * NAMED_VALUE + (TREE_NODE_ENTRIES + 3) * size_of::<usize>();
const TABLE_ENTRY: usize = NAMED_VALUE + 4 * size_of::<usize>();
const SMALLEST_MAP: usize = if MAPS_ARE_TREES {
    TREE_NODE
} else {
    4 * TABLE_ENTRY
};
const MAP_ENTRY: usize = if MAPS_ARE_TREES {
    TREE_NODE / FEWEST_TREE_NODE_ENTRIES
} else {
    3 * TABLE_ENTRY
};
const LIST_ENTRY: usize = 3 * size_of::<Value>();
const SMALLEST_LIST: usize = 4 * size_of::<Value>();
const TEXT_OVERHEAD: usize = 16;

pub(crate) fn unfolded_size(json: &str) -> usize {
    let mut size = json.len();
    let mut in_text = false;
    let mut escaped = false;
    let mut maps: u128 = 0;
    for byte in json.bytes() {
        if in_text {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_text = false,
                _ => {}
            }
            continue;
        }
        size += match byte {
            b'"' => {
                in_text = true;
                TEXT_OVERHEAD
            }
            b'{' => {
                maps = maps << 1 | 1;
                SMALLEST_MAP
            }
            b'[' => {
                maps <<= 1;
                SMALLEST_LIST
            }
            b'}' | b']' => {
                maps >>= 1;
                0
            }
            b',' if maps & 1 == 1 => MAP_ENTRY,
            b',' => LIST_ENTRY,
            _ => 0,
        };
    }
    size
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::departure::Departure;

    #[test]
    fn the_estimate_sees_through_texts_and_counts_what_unfolds() {
        assert!(unfolded_size(&format!(r#"{{"a":"{}"}}"#, ",[{".repeat(1000))) < 5_000);
        assert!(unfolded_size(r#"{"a":"\",[[[[[[[["}"#) < 2_000);
        assert!(unfolded_size(&format!("[0{}]", ",0".repeat(999))) >= 32_000);
        assert!(unfolded_size(&format!("[{}{{\"\":0}}]", "{\"\":0},".repeat(999))) >= 400_000);
    }

    #[test]
    fn one_owner_never_holds_two_payloads_and_a_large_one_keeps_its_turn() {
        let payloads = Payloads::new(PayloadLimits {
            at_once: 100,
            largest: 90,
        });
        assert_eq!(
            payloads.enter(1, 91).err(),
            Some(NotUnfolded::TooLarge { largest: 90 })
        );
        let first = payloads.enter(1, 60).unwrap();
        let order = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for (owner, cost, queued) in [(2, 90, 1), (3, 10, 2)] {
                let (payloads, order) = (&payloads, &order);
                scope.spawn(move || {
                    let entered = payloads.enter(owner, cost).unwrap();
                    lock(order).push(owner);
                    drop(entered);
                });
                while lock(&payloads.state).queue.len() < queued {
                    std::thread::yield_now();
                }
            }
            scope.spawn(|| {
                let _again = payloads.enter(1, 90).unwrap();
                lock(&order).push(1);
            });
            assert!(lock(&order).is_empty());
            drop(first);
        });
        assert_eq!(lock(&order).len(), 3);
        assert_eq!(lock(&payloads.state).granted, 0);
        assert!(lock(&payloads.state).owners.is_empty());
    }

    #[test]
    fn a_payload_whose_caller_leaves_gives_its_turn_to_the_next_one() {
        let payloads = Payloads::new(PayloadLimits {
            at_once: 100,
            largest: 100,
        });
        let first = payloads.enter(1, 60).unwrap();
        let departure = Arc::new(Departure::default());
        std::thread::scope(|scope| {
            let left = [(1, 10), (2, 60)].map(|(owner, cost)| {
                let (payloads, departure) = (&payloads, &departure);
                scope.spawn(move || departure.while_answering(|| payloads.enter(owner, cost).err()))
            });
            while lock(&payloads.state).queue.is_empty() {
                std::thread::yield_now();
            }
            let next = scope.spawn(|| payloads.enter(3, 40).is_ok());
            departure.leave();
            assert!(next.join().unwrap());
            for left in left {
                assert_eq!(left.join().unwrap(), Some(NotUnfolded::CallerLeft));
            }
        });
        drop(first);
        assert_eq!(lock(&payloads.state).granted, 0);
        assert!(lock(&payloads.state).owners.is_empty());
        assert!(lock(&payloads.state).queue.is_empty());
    }

    struct Bell(std::sync::atomic::AtomicUsize);

    impl Wake for Bell {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn waiting_readers_are_served_in_turn_and_one_that_leaves_lets_the_next_pass() {
        let unread = Unread::new(100, 50);
        let bells: Vec<Arc<Bell>> = (0..3).map(|_| Arc::new(Bell(0.into()))).collect();
        let waiter = |index: usize| -> Weak<dyn Wake> {
            let bell: Arc<dyn Wake> = Arc::clone(&bells[index]) as Arc<dyn Wake>;
            Arc::downgrade(&bell)
        };
        let rang = |index: usize| bells[index].0.load(Ordering::Relaxed);
        let mut tickets = [None; 3];
        assert!(unread.take(80, Share::Ahead, &mut tickets[0], &waiter(0)));
        assert!(!unread.take(60, Share::Ahead, &mut tickets[1], &waiter(1)));
        assert!(!unread.take(10, Share::Ahead, &mut tickets[2], &waiter(2)));
        unread.give_back(10);
        assert_eq!((rang(1), rang(2)), (1, 0));
        assert!(!unread.take(60, Share::Ahead, &mut tickets[1], &waiter(1)));
        let mut first = None;
        assert!(unread.take(50, Share::First, &mut first, &waiter(0)));
        unread.give_back(50);
        unread.leave(tickets[1].take());
        assert_eq!(rang(2), 1);
        assert!(unread.take(10, Share::Ahead, &mut tickets[2], &waiter(2)));
        unread.give_back(80);
        assert_eq!(lock(&unread.state).granted, 0);
        assert!(unread.take(1_000, Share::Ahead, &mut tickets[0], &waiter(0)));
    }
}
