use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::runtime::{Checkpoint, OutputSlice};
use crate::sealed_file::SealedFile;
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

pub(crate) struct SealedTail {
    start: u64,
    end: u64,
    file: SealedFile,
    keep_reopened: Duration,
    reopened: Mutex<Reopened>,
    opened_bytes: AtomicUsize,
}

#[derive(Default)]
pub(crate) struct Reopened {
    output: Option<Arc<Vec<u8>>>,
    read_at: Option<Instant>,
    will_be_closed: bool,
}

impl SealedTail {
    pub(crate) fn new(copy: &TailCopy, file: SealedFile, keep_reopened: Duration) -> Self {
        Self {
            start: copy.start,
            end: copy.end,
            file,
            keep_reopened,
            reopened: Mutex::default(),
            opened_bytes: AtomicUsize::new(0),
        }
    }

    pub(crate) fn hold(&self) -> std::sync::MutexGuard<'_, Reopened> {
        self.reopened
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn output(self: &Arc<Self>) -> std::io::Result<Arc<Vec<u8>>> {
        let mut reopened = self.hold();
        let output = match &reopened.output {
            Some(output) => Arc::clone(output),
            None => Arc::new(self.file.read()?),
        };
        let now = Instant::now();
        reopened.read_at = Some(now);
        self.opened_bytes.store(output.len(), Ordering::Release);
        reopened.output = Some(Arc::clone(&output));
        if !std::mem::replace(&mut reopened.will_be_closed, true) {
            self.close_at(now + self.keep_reopened);
        }
        Ok(output)
    }

    fn close_at(self: &Arc<Self>, due: Instant) {
        let sealed = Arc::downgrade(self);
        self.file.room().at(due, move || {
            if let Some(sealed) = sealed.upgrade() {
                sealed.close_if_unread();
            }
        });
    }

    fn close_if_unread(self: &Arc<Self>) {
        let mut reopened = self.hold();
        let due = reopened.read_at.map(|read_at| read_at + self.keep_reopened);
        match due.filter(|due| reopened.output.is_some() && *due > Instant::now()) {
            Some(due) => self.close_at(due),
            None => {
                *reopened = Reopened::default();
                self.opened_bytes.store(0, Ordering::Release);
            }
        }
    }

    fn close(&self) {
        if let Ok(mut reopened) = self.reopened.try_lock() {
            reopened.output = None;
            self.opened_bytes.store(0, Ordering::Release);
        }
    }
}

pub(crate) struct TailCopy {
    start: u64,
    end: u64,
    output: Option<Vec<u8>>,
}

impl TailCopy {
    pub(crate) fn output_to_write(&self) -> Option<&[u8]> {
        self.output.as_deref()
    }
}

struct StreamState {
    sealed: Option<Arc<SealedTail>>,
    last_screen: Option<Arc<LastScreen>>,
    tail: Option<OutputTail>,
    end_offset: u64,
    live: bool,
    publications: u64,
    inband: VecDeque<u64>,
}

impl StreamState {
    fn start_offset(&self) -> u64 {
        let Some(tail) = &self.tail else {
            return self.end_offset;
        };
        match &self.sealed {
            Some(sealed) => sealed
                .start
                .max(self.end_offset.saturating_sub(tail.capacity() as u64)),
            None => tail.start_offset(),
        }
    }

    fn forget_evicted_output(&mut self) {
        let start = self.start_offset();
        self.sealed.take_if(|sealed| sealed.end <= start);
        self.forget_evicted_inband();
    }

    fn forget_evicted_inband(&mut self) {
        let start = if self.tail.is_some() {
            self.start_offset()
        } else {
            u64::MAX
        };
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

#[derive(Default)]
pub struct LaunchOutput(Mutex<Option<(u64, StreamFollower)>>);

impl LaunchOutput {
    pub(crate) fn record(&self, runtime: u64, stream: &Arc<OutputStream>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some((runtime, stream.follow()));
    }

    pub(crate) fn take(&self) -> Option<(u64, StreamFollower)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl std::fmt::Debug for LaunchOutput {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("LaunchOutput").finish_non_exhaustive()
    }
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
                sealed: None,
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
            state.forget_evicted_output();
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
            allocated_bytes: state.tail.as_ref().map_or(0, OutputTail::allocated_bytes)
                + state
                    .sealed
                    .as_ref()
                    .map_or(0, |sealed| sealed.opened_bytes.load(Ordering::Acquire)),
        }
    }

    pub(crate) fn sealed_file_bytes(&self) -> u64 {
        self.lock()
            .sealed
            .as_ref()
            .map_or(0, |sealed| sealed.file.file_bytes())
    }

    #[cfg(test)]
    pub(crate) fn close_sealed_output(&self) {
        let sealed = self.lock().sealed.clone();
        if let Some(sealed) = sealed {
            sealed.close();
        }
    }

    pub(crate) fn copy_tail(&self) -> std::io::Result<TailCopy> {
        let moved = || std::io::Error::other("the output moved");
        let state = self.lock();
        let tail = state.tail.as_ref().ok_or_else(moved)?;
        let (start, end) = (state.start_offset(), state.end_offset);
        if tail.retained_bytes() == 0 {
            return Ok(TailCopy {
                start,
                end,
                output: None,
            });
        }
        let (_, recent) = tail
            .read_from(tail.start_offset(), usize::MAX)
            .map_err(|_| moved())?;
        let sealed = state.sealed.clone();
        drop(state);
        let output = match sealed {
            Some(sealed) => {
                let mut output = sealed.output()?[(start - sealed.start) as usize..].to_vec();
                sealed.close();
                output.extend_from_slice(&recent);
                output
            }
            None => recent,
        };
        Ok(TailCopy {
            start,
            end,
            output: Some(output),
        })
    }

    pub(crate) fn let_go_of_tail(&self, end: u64, sealed: Option<SealedTail>) -> bool {
        let mut state = self.lock();
        if state.end_offset != end {
            return false;
        }
        let Some(tail) = state.tail.as_ref() else {
            return false;
        };
        let capacity = tail.capacity();
        match sealed {
            Some(sealed) => state.sealed = Some(Arc::new(sealed)),
            None if tail.retained_bytes() > 0 => return false,
            None => {}
        }
        state.tail = Some(OutputTail::starting_at(end, capacity));
        true
    }

    #[cfg(test)]
    pub(crate) fn sealed_output(&self) -> Arc<SealedTail> {
        self.lock().sealed.clone().expect("a sealed tail")
    }

    #[cfg(test)]
    pub(crate) fn damage_sealed_output(&self) {
        self.sealed_output().file.damage();
    }

    pub(crate) fn invalidate_screen(&self) {
        let mut state = self.lock();
        let Some(tail) = state.tail.as_ref() else {
            return;
        };
        let capacity = tail.capacity();
        state.end_offset = state.end_offset.saturating_add(1);
        state.tail = Some(OutputTail::starting_at(state.end_offset, capacity));
        state.sealed = None;
        state.inband.clear();
        state.publications += 1;
        drop(state);
        self.changed.notify_all();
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
        state.sealed = None;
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
        let mut state = self.lock();
        let mut older = Vec::new();
        while let Some(sealed) = state
            .sealed
            .clone()
            .filter(|sealed| max > 0 && from < sealed.end)
        {
            let start = state.start_offset();
            if from < start {
                break;
            }
            drop(state);
            let output = sealed.output();
            state = self.lock();
            if !state
                .sealed
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &sealed))
            {
                continue;
            }
            match output {
                Ok(output) => {
                    let skip = (from - sealed.start) as usize;
                    let end = output.len().min(skip.saturating_add(max));
                    older = output[skip..end].to_vec();
                    if end == output.len() {
                        sealed.close();
                    }
                    break;
                }
                Err(error) => {
                    log::error!(
                        "paneflow-host: the recent output of a terminal that slept is lost, and the windows behind it start again: {error}"
                    );
                    state.sealed = None;
                    state.forget_evicted_inband();
                }
            }
        }
        let end = state.end_offset;
        let (offset, data) = match state.tail.as_ref() {
            Some(tail) if !older.is_empty() => {
                let left = max - older.len();
                if left > 0 {
                    let (_, recent) = tail.read_from(from + older.len() as u64, left)?;
                    older.extend_from_slice(&recent);
                }
                (from, older)
            }
            Some(_) if max == 0 && (state.start_offset()..=end).contains(&from) => {
                (from, Vec::new())
            }
            Some(tail) => tail.read_from(from, max).map_err(|evicted| TailEvicted {
                tail_start: state.start_offset(),
                ..evicted
            })?,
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

    fn put_to_sleep(stream: &OutputStream, room: &Arc<crate::sealed_file::SleepRoom>) {
        let copy = stream.copy_tail().unwrap();
        let sealed = copy.output_to_write().map(|output| {
            let kept = std::sync::atomic::AtomicBool::new(false);
            SealedTail::new(
                &copy,
                room.seal(output, &kept).unwrap(),
                Duration::from_millis(50),
            )
        });
        assert!(stream.let_go_of_tail(copy.end, sealed));
    }

    #[test]
    fn output_on_disk_answers_every_offset_like_output_in_memory() {
        let home = tempfile::tempdir().unwrap();
        let room = crate::sealed_file::SleepRoom::reserve(home.path()).unwrap();
        let (slept, awake) = (OutputStream::new(5_000), OutputStream::new(5_000));
        let nonce = 77;
        for round in 0..8_u64 {
            for stream in [&slept, &awake] {
                for line in 0..40 {
                    stream.append(format!("round {round} line {line}\r\n").as_bytes());
                }
                stream.append_inband(&serde_json::json!({"type": "resize", "cols": round}));
                stream.append(b"cut \x1b[3");
            }
            if round % 3 != 2 {
                put_to_sleep(&slept, &room);
                let status = slept.status();
                assert_eq!((status.allocated_bytes, status.retained_bytes), (0, 0));
            }
            let end = awake.end_offset();
            for from in (0..end + 3).step_by(23).chain([end - 1, end, end + 1]) {
                for max in [0, 1, 50, usize::MAX] {
                    assert_eq!(
                        slept.read_sealed(from, max, nonce),
                        awake.read_sealed(from, max, nonce),
                        "round {round} from {from} max {max}"
                    );
                }
            }
            slept.close_sealed_output();
        }
    }

    #[test]
    fn output_since_the_copy_keeps_the_output_in_memory() {
        let home = tempfile::tempdir().unwrap();
        let room = crate::sealed_file::SleepRoom::reserve(home.path()).unwrap();
        let stream = OutputStream::new(5_000);
        stream.append(b"before");
        let copy = stream.copy_tail().unwrap();
        let kept = std::sync::atomic::AtomicBool::new(false);
        let file = room.seal(copy.output_to_write().unwrap(), &kept).unwrap();
        stream.append(b" after");
        assert!(
            !stream.let_go_of_tail(copy.end, Some(SealedTail::new(&copy, file, Duration::ZERO)))
        );
        assert_eq!(stream.read(0, usize::MAX).unwrap().data, b"before after");
        assert_eq!(stream.status().retained_bytes, 12);
    }

    #[test]
    fn unreadable_output_sends_a_window_behind_to_a_fresh_copy() {
        let home = tempfile::tempdir().unwrap();
        let room = crate::sealed_file::SleepRoom::reserve(home.path()).unwrap();
        let stream = OutputStream::new(5_000);
        let end = stream.append(b"what was shown");
        put_to_sleep(&stream, &room);
        stream.damage_sealed_output();
        assert!(stream.read(end, 10).unwrap().data.is_empty());
        assert!(stream.read(end - 1, 10).is_err());
        stream.append(b"next");
        assert_eq!(stream.read(end, 10).unwrap().data, b"next");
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
                remote_generation: None,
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
