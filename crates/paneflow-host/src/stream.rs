use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::runtime::{Checkpoint, OutputSlice};
use crate::tail::{OutputTail, TailEvicted};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamWait {
    Published,
    Ended,
    Deadline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamStatus {
    pub end_offset: u64,
    pub live: bool,
    pub retained_bytes: usize,
    pub allocated_bytes: usize,
}

pub const LAST_SCREEN_WINDOW: Duration = paneflow_wire::data::RESUME_WINDOW.saturating_mul(3);

pub static LAST_SCREENS: ScreenBudget =
    ScreenBudget::new(crate::host::CHECKPOINT_STAGING_BUDGET_BYTES);

#[derive(Debug)]
pub struct ScreenBudget {
    limit: usize,
    held: AtomicUsize,
}

impl ScreenBudget {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            held: AtomicUsize::new(0),
        }
    }

    pub fn reserve(&'static self, bytes: usize) -> Option<ScreenLease> {
        self.held
            .try_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                held.checked_add(bytes).filter(|total| *total <= self.limit)
            })
            .ok()
            .map(|_| ScreenLease {
                budget: self,
                bytes,
            })
    }
}

#[derive(Debug)]
pub struct ScreenLease {
    budget: &'static ScreenBudget,
    bytes: usize,
}

impl Drop for ScreenLease {
    fn drop(&mut self) {
        self.budget.held.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

#[derive(Debug)]
pub struct LastScreen {
    pub checkpoint: Checkpoint,
    pub child_exited: serde_json::Value,
    pub kept_until: Instant,
    pub lease: ScreenLease,
}

struct StreamState {
    last_screen: Option<Arc<LastScreen>>,
    tail: Option<OutputTail>,
    end_offset: u64,
    live: bool,
    publications: u64,
    inband: VecDeque<u64>,
}

impl StreamState {
    fn forget_evicted_inband(&mut self) {
        let start = self
            .tail
            .as_ref()
            .map_or(u64::MAX, crate::tail::OutputTail::start_offset);
        while self
            .inband
            .front()
            .is_some_and(|at| at + paneflow_wire::data::MARKER_BYTES as u64 <= start)
        {
            self.inband.pop_front();
        }
    }
}

pub struct OutputStream {
    state: Mutex<StreamState>,
    changed: Condvar,
    followers: AtomicUsize,
}

pub struct StreamFollower(Arc<OutputStream>);

impl std::ops::Deref for StreamFollower {
    type Target = OutputStream;

    fn deref(&self) -> &OutputStream {
        &self.0
    }
}

impl Drop for StreamFollower {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        if self.0.followers.fetch_sub(1, Ordering::AcqRel) == 1 {
            state.last_screen = None;
        }
    }
}

impl OutputStream {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(StreamState {
                last_screen: None,
                tail: Some(OutputTail::new(capacity)),
                end_offset: 0,
                live: true,
                publications: 0,
                inband: VecDeque::new(),
            }),
            changed: Condvar::new(),
            followers: AtomicUsize::new(0),
        })
    }

    pub fn follow(self: &Arc<Self>) -> StreamFollower {
        self.followers.fetch_add(1, Ordering::AcqRel);
        StreamFollower(Arc::clone(self))
    }

    pub fn is_followed(&self) -> bool {
        self.followers.load(Ordering::Acquire) > 0
    }

    pub fn keep_for_followers(&self, screen: LastScreen) {
        let mut state = self.lock();
        if self.is_followed() {
            state.last_screen = Some(Arc::new(screen));
        }
    }

    pub fn last_screen(&self) -> Option<Arc<LastScreen>> {
        self.lock()
            .last_screen
            .clone()
            .filter(|screen| Instant::now() < screen.kept_until)
    }

    pub fn forget_stale_screen(&self) {
        self.lock()
            .last_screen
            .take_if(|screen| Instant::now() >= screen.kept_until);
    }

    fn lock(&self) -> MutexGuard<'_, StreamState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn append(&self, chunk: &[u8]) -> u64 {
        self.append_marked(chunk, false)
    }

    pub fn append_inband(&self, message: &serde_json::Value) -> u64 {
        let bytes = paneflow_wire::data::inband(paneflow_wire::data::UNSEALED_NONCE, message);
        self.append_marked(&bytes, true)
    }

    fn append_marked(&self, chunk: &[u8], inband: bool) -> u64 {
        let mut state = self.lock();
        let at = state.end_offset;
        if let Some(tail) = state.tail.as_mut() {
            tail.append(chunk);
            state.end_offset = tail.end_offset();
            if inband {
                state.inband.push_back(at);
            }
            state.forget_evicted_inband();
        }
        state.publications += 1;
        let end = state.end_offset;
        drop(state);
        self.changed.notify_all();
        end
    }

    pub fn end_offset(&self) -> u64 {
        self.lock().end_offset
    }

    pub fn status(&self) -> StreamStatus {
        let state = self.lock();
        StreamStatus {
            end_offset: state.end_offset,
            live: state.live,
            retained_bytes: state.tail.as_ref().map_or(0, OutputTail::retained_bytes),
            allocated_bytes: state.tail.as_ref().map_or(0, OutputTail::allocated_bytes),
        }
    }

    pub fn finish(&self) {
        let mut state = self.lock();
        state.live = false;
        state.publications += 1;
        drop(state);
        self.changed.notify_all();
    }

    pub fn release(&self) {
        let mut state = self.lock();
        state.live = false;
        state.tail = None;
        state.inband.clear();
        state.publications += 1;
        drop(state);
        self.changed.notify_all();
    }

    pub fn wake(&self) {
        let mut state = self.lock();
        state.publications += 1;
        drop(state);
        self.changed.notify_all();
    }

    pub fn read(&self, from: u64, max: usize) -> Result<OutputSlice, TailEvicted> {
        self.read_inner(from, max, None)
    }

    pub fn read_sealed(
        &self,
        from: u64,
        max: usize,
        nonce: u64,
    ) -> Result<OutputSlice, TailEvicted> {
        self.read_inner(from, max, Some(nonce))
    }

    fn read_inner(
        &self,
        from: u64,
        max: usize,
        nonce: Option<u64>,
    ) -> Result<OutputSlice, TailEvicted> {
        let state = self.lock();
        let end = state.end_offset;
        let (offset, data) = match state.tail.as_ref() {
            Some(tail) => tail.read_from(from, max)?,
            None if from == end => (from, Vec::new()),
            None => {
                return Err(TailEvicted {
                    requested: from,
                    tail_start: end,
                    tail_end: end,
                });
            }
        };
        let mut data = data;
        if let Some(nonce) = nonce {
            seal(&state.inband, offset, &mut data, nonce);
        }
        Ok(OutputSlice {
            offset,
            data,
            end_offset: end,
            live: state.live,
        })
    }

    pub fn wait_past(&self, offset: u64, deadline: Instant) -> StreamWait {
        let mut state = self.lock();
        loop {
            if state.end_offset > offset {
                return StreamWait::Published;
            }
            if !state.live {
                return StreamWait::Ended;
            }
            let now = Instant::now();
            if now >= deadline {
                return StreamWait::Deadline;
            }
            let seen = state.publications;
            let (next, _) = self
                .changed
                .wait_timeout_while(state, deadline - now, |state| state.publications == seen)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
        }
    }
}

fn seal(inband: &VecDeque<u64>, offset: u64, data: &mut [u8], nonce: u64) {
    let marker = paneflow_wire::data::marker(nonce);
    let end = offset + data.len() as u64;
    for &at in inband {
        let marker_end = at + marker.len() as u64;
        if marker_end <= offset {
            continue;
        }
        if at >= end {
            break;
        }
        for position in at.max(offset)..marker_end.min(end) {
            data[(position - offset) as usize] = marker[(position - at) as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_publication_between_read_and_wait_is_never_lost() {
        let stream = OutputStream::new(1024);
        let waiter = Arc::clone(&stream);
        let end = stream.append(b"abc");
        let handle = std::thread::spawn(move || {
            waiter.wait_past(end, Instant::now() + Duration::from_secs(5))
        });
        std::thread::sleep(Duration::from_millis(20));
        stream.append(b"d");
        assert_eq!(handle.join().unwrap(), StreamWait::Published);
        let slice = stream.read(end, 16).unwrap();
        assert_eq!(slice.data, b"d");
        assert_eq!(slice.end_offset, 4);
    }

    #[test]
    fn a_notification_before_the_wait_returns_immediately() {
        let stream = OutputStream::new(1024);
        stream.append(b"early");
        assert_eq!(
            stream.wait_past(0, Instant::now() + Duration::from_secs(5)),
            StreamWait::Published
        );
        assert_eq!(
            stream.wait_past(5, Instant::now() + Duration::from_millis(20)),
            StreamWait::Deadline
        );
    }

    #[test]
    fn finishing_and_releasing_wake_waiters_and_keep_the_final_offset() {
        let stream = OutputStream::new(4);
        stream.append(b"0123456789");
        let waiter = Arc::clone(&stream);
        let handle = std::thread::spawn(move || {
            waiter.wait_past(10, Instant::now() + Duration::from_secs(5))
        });
        std::thread::sleep(Duration::from_millis(20));
        stream.finish();
        assert_eq!(handle.join().unwrap(), StreamWait::Ended);
        assert!(stream.read(10, 4).unwrap().data.is_empty());
        stream.release();
        assert_eq!(stream.status().retained_bytes, 0);
        assert_eq!(stream.read(10, 4).unwrap().end_offset, 10);
        assert!(!stream.read(10, 4).unwrap().live);
        assert!(stream.read(8, 4).is_err(), "released bytes are evicted");
    }

    #[test]
    fn the_last_screen_outlives_the_tail_until_its_last_follower_leaves() {
        static BUDGET: ScreenBudget = ScreenBudget::new(5);
        let screen = |kept_until: Instant| LastScreen {
            checkpoint: Checkpoint {
                generation: paneflow_config::schema::SessionGeneration::FIRST,
                offset: 5,
                cols: 80,
                rows: 24,
                snapshot: vec![1, 2, 3],
                cell: crate::host::CellSize {
                    width: 8,
                    height: 16,
                },
                size_owner: None,
                appearance: None,
                runtime_id: 7,
                requests: paneflow_terminal_ghostty::RecentRequests::default(),
                facts: paneflow_terminal_ghostty::ProgramFacts::default(),
            },
            child_exited: serde_json::json!({"type": "child_exited"}),
            kept_until,
            lease: BUDGET.reserve(3).expect("room for one screen"),
        };
        let later = Instant::now() + LAST_SCREEN_WINDOW;
        let unwatched = OutputStream::new(4);
        unwatched.keep_for_followers(screen(later));
        assert!(unwatched.last_screen().is_none());

        let stream = OutputStream::new(4);
        let (behind, reopened) = (stream.follow(), stream.follow());
        stream.append(b"final");
        stream.keep_for_followers(screen(later));
        assert!(
            BUDGET.reserve(3).is_none(),
            "the kept screen fills the budget"
        );
        stream.finish();
        stream.release();
        drop(behind);
        assert_eq!(
            reopened.last_screen().unwrap().checkpoint.snapshot,
            [1, 2, 3]
        );
        drop(reopened);
        assert!(stream.last_screen().is_none());

        let idle = stream.follow();
        stream.keep_for_followers(screen(Instant::now()));
        assert!(stream.last_screen().is_none());
        stream.forget_stale_screen();
        assert!(
            BUDGET.reserve(5).is_some(),
            "a client that never closes does not hold the memory"
        );
        drop(idle);
    }

    #[test]
    fn a_sealed_read_writes_its_nonce_over_recorded_messages_only_across_splits_and_eviction() {
        use paneflow_wire::data::{MARKER_BYTES, UNSEALED_NONCE, inband, random_nonce};
        let message = serde_json::json!({"type": "reset"});
        let unsealed = inband(UNSEALED_NONCE, &message);
        let capacity = 4 * MARKER_BYTES;
        let stream = OutputStream::new(capacity);
        stream.append(b"ab");
        stream.append_inband(&message);
        stream.append(&unsealed);
        let nonce = random_nonce();
        let sealed = inband(nonce, &message);

        let mut joined = Vec::new();
        loop {
            let slice = stream.read_sealed(joined.len() as u64, 5, nonce).unwrap();
            if slice.data.is_empty() {
                break;
            }
            joined.extend(slice.data);
        }
        assert_eq!(
            joined,
            [b"ab".as_slice(), &sealed, &unsealed].concat(),
            "only the recorded message is sealed, program bytes stay as written"
        );
        assert_eq!(
            stream.read(0, usize::MAX).unwrap().data,
            [b"ab".as_slice(), &unsealed, &unsealed].concat(),
            "a plain read carries no nonce"
        );

        let filler = capacity + 5 - (2 + 2 * unsealed.len());
        stream.append(&vec![b'x'; filler]);
        let evicted_head = stream.read_sealed(5, 4, nonce).unwrap();
        assert_eq!(
            evicted_head.data,
            sealed[3..7],
            "a cut marker is still sealed"
        );
        assert_eq!(stream.read(5, 4).unwrap().data, unsealed[3..7]);
    }
}
