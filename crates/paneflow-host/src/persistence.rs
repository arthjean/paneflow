use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionGeneration, SessionId};
use serde::Serialize;

use crate::manifest::{self, SessionManifest};

pub const QUEUE_BUDGET_BYTES: usize = 8 * 1024 * 1024;

pub const FINAL_RESERVE_BYTES: usize = 16 * 1024;

pub const RETRY_INTERVAL: Duration = Duration::from_secs(5);

const LAST_WRITES_LIMIT: Duration = crate::HostTimings::DEFAULT.critical_write_deadline;

const CANCEL_CHECK_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteClass {
    Metadata,
    Critical,
    Final,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PersistError {
    #[error("the persistence queue is full ({queued} of {budget} bytes queued)")]
    QueueFull { queued: usize, budget: usize },
    #[error("persistence did not complete within {0:?}; the revision remains queued")]
    Timeout(Duration),
    #[error(
        "the disk did not finish the write under way in time, and {discarded} queued job(s) were discarded"
    )]
    GivenUp { discarded: usize },
    #[error("the persistence service has stopped")]
    Stopped,
    #[error("a later record of this session has taken the place of this one")]
    Replaced,
    #[error("{0}")]
    Storage(String),
}

#[derive(Default)]
pub struct SessionPersistence {
    revision: AtomicU64,
    written: AtomicU64,
    outcome: AtomicU64,
    removed: AtomicBool,
    reserved: AtomicBool,
    seed_skipped: AtomicBool,
    error: Mutex<Option<String>>,
}

impl SessionPersistence {
    pub fn error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn clear_error(&self) {
        *self
            .error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn set_error(&self, error: Option<String>) {
        *self
            .error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    pub fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn expect_outcome(&self) {
        self.outcome
            .store(self.revision.load(Ordering::Acquire) + 1, Ordering::Release);
    }

    pub fn unsaved_reason(&self) -> Option<String> {
        let error = self.error();
        if self.written_revision() >= self.outcome.load(Ordering::Acquire) {
            return error;
        }
        Some(match error {
            Some(error) => format!("this outcome is not saved yet: {error}"),
            None => "this outcome is not saved yet".to_string(),
        })
    }

    pub fn written_revision(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    pub fn mark_removed(&self) {
        self.removed.store(true, Ordering::Release);
    }

    pub fn is_removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }
}

pub struct ManifestRevision {
    pub session: SessionId,
    pub generation: SessionGeneration,
    pub revision: u64,
    pub manifest: Vec<u8>,
    pub seed: Option<Vec<u8>>,
    pub state: Arc<SessionPersistence>,
    pub class: WriteClass,
}

impl ManifestRevision {
    pub fn encode(
        manifest: &SessionManifest,
        revision: u64,
        state: &Arc<SessionPersistence>,
        class: WriteClass,
    ) -> Result<Self, PersistError> {
        let bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|error| PersistError::Storage(error.to_string()))?;
        if bytes.len() as u64 > manifest::MAX_MANIFEST_BYTES {
            return Err(PersistError::Storage(
                "session manifest exceeds its reload size limit".to_string(),
            ));
        }
        let seed = manifest.last_hook.as_ref().map(|hook| {
            manifest::encode_hook_seed(
                &hook.hook_event_name,
                hook.tool_name.as_deref(),
                manifest.generation,
                manifest.hook_revision,
            )
        });
        Ok(Self {
            session: manifest.session.clone(),
            generation: manifest.generation,
            revision,
            manifest: bytes,
            seed,
            state: Arc::clone(state),
            class,
        })
    }

    fn bytes(&self) -> usize {
        self.manifest.len() + self.seed.as_ref().map_or(0, Vec::len)
    }
}

type Completion = SyncSender<Result<(), PersistError>>;

type Exclusive = Box<dyn FnOnce() -> Result<(), PersistError> + Send + 'static>;

enum Job {
    Manifest(ManifestRevision, Option<Completion>),
    Remove {
        session: SessionId,
        state: Arc<SessionPersistence>,
        done: Option<Completion>,
    },
    Exclusive {
        run: Exclusive,
        owner: Option<Holder>,
        done: Option<Completion>,
    },
    Barrier(Completion),
}

type Holder = (SessionId, Arc<SessionPersistence>);

impl Job {
    fn bytes(&self) -> usize {
        match self {
            Job::Manifest(record, _) => record.bytes(),
            _ => 0,
        }
    }

    fn holder(&self) -> Option<(&SessionId, &Arc<SessionPersistence>)> {
        match self {
            Job::Manifest(record, _) => Some((&record.session, &record.state)),
            Job::Remove { session, state, .. } => Some((session, state)),
            Job::Exclusive { owner, .. } => owner.as_ref().map(|(session, state)| (session, state)),
            Job::Barrier(_) => None,
        }
    }

    fn into_completion(self) -> Option<Completion> {
        match self {
            Job::Manifest(_, done) | Job::Remove { done, .. } | Job::Exclusive { done, .. } => done,
            Job::Barrier(done) => Some(done),
        }
    }
}

#[derive(Default)]
struct Queue {
    ordered: VecDeque<Job>,
    metadata: BTreeMap<SessionId, ManifestRevision>,
    metadata_order: VecDeque<SessionId>,
    pending_final: BTreeMap<SessionId, ManifestRevision>,
    queued_bytes: usize,
    reserved_bytes: usize,
    stopped: bool,
    peak_queued_bytes: usize,
    metadata_rejected: u64,
    holders: BTreeMap<SessionId, Arc<SessionPersistence>>,
    writing: Option<SessionId>,
    removals_done: u64,
}

impl Queue {
    fn jobs(&self) -> usize {
        self.ordered.len() + self.metadata.len() + self.pending_final.len()
    }

    fn has_work(&self) -> bool {
        !self.ordered.is_empty() || !self.metadata.is_empty()
    }

    fn has_another_holder(&self, session: &SessionId, state: &Arc<SessionPersistence>) -> bool {
        self.holders
            .get(session)
            .is_some_and(|holder| !Arc::ptr_eq(holder, state))
    }

    fn answer_without_writing(
        &self,
        session: &SessionId,
        state: &Arc<SessionPersistence>,
    ) -> Option<Result<(), PersistError>> {
        if state.is_removed() {
            return Some(Ok(()));
        }
        self.has_another_holder(session, state)
            .then_some(Err(PersistError::Replaced))
    }

    fn give_to(&mut self, session: &SessionId, state: &Arc<SessionPersistence>) -> bool {
        self.holders.insert(session.clone(), Arc::clone(state));
        self.forget_unwritten(session, |holder| !Arc::ptr_eq(holder, state));
        self.ordered.iter().any(|job| {
            matches!(job, Job::Remove { session: removed, state: old, .. }
                if removed == session && !Arc::ptr_eq(old, state))
        })
    }

    fn forget_unwritten(
        &mut self,
        session: &SessionId,
        is_forgotten: impl Fn(&Arc<SessionPersistence>) -> bool,
    ) {
        if self
            .metadata
            .get(session)
            .is_some_and(|queued| is_forgotten(&queued.state))
            && let Some(previous) = self.metadata.remove(session)
        {
            self.queued_bytes = self.queued_bytes.saturating_sub(previous.bytes());
        }
        if self
            .pending_final
            .get(session)
            .is_some_and(|held| is_forgotten(&held.state))
        {
            self.pending_final.remove(session);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct QueueReport {
    pub queued_bytes: usize,
    pub peak_queued_bytes: usize,
    pub budget_bytes: usize,
    pub reserved_bytes: usize,
    pub queued_jobs: usize,
    pub pending_final_revisions: usize,
    pub metadata_rejected: u64,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    written: Condvar,
}

pub struct Persistence {
    shared: Arc<Shared>,
    writer: ThreadId,
    writer_ended: Mutex<Receiver<()>>,
    given_up: AtomicBool,
}

impl Persistence {
    #[cfg(test)]
    pub fn start(home: &Path) -> std::io::Result<Self> {
        Self::start_owning(home, ())
    }

    pub fn start_owning(home: &Path, owner: impl Send + 'static) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            written: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        let worker_home = home.to_path_buf();
        let (running, writer_ended) = sync_channel::<()>(0);
        let writer = std::thread::Builder::new()
            .name("paneflow-host-persist".into())
            .spawn(move || {
                let _running = running;
                let _owner = owner;
                writer_loop(&worker_home, &worker);
            })?;
        Ok(Self {
            shared,
            writer: writer.thread().id(),
            writer_ended: Mutex::new(writer_ended),
            given_up: AtomicBool::new(false),
        })
    }

    pub fn report(&self) -> QueueReport {
        let queue = self.lock();
        QueueReport {
            queued_bytes: queue.queued_bytes,
            peak_queued_bytes: queue.peak_queued_bytes,
            budget_bytes: QUEUE_BUDGET_BYTES,
            reserved_bytes: queue.reserved_bytes,
            queued_jobs: queue.ordered.len() + queue.metadata.len(),
            pending_final_revisions: queue.pending_final.len(),
            metadata_rejected: queue.metadata_rejected,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn stop_writer(&self) {
        self.lock().stopped = true;
        self.shared.wake.notify_all();
    }

    pub fn end_within(&self, limit: Duration) -> Result<(), PersistError> {
        self.stop_writer();
        if std::thread::current().id() == self.writer {
            return Ok(());
        }
        let limit = if self.given_up.load(Ordering::Acquire) {
            Duration::ZERO
        } else {
            limit
        };
        let ended = self
            .writer_ended
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv_timeout(limit);
        if ended != Err(RecvTimeoutError::Timeout) {
            return Ok(());
        }
        self.given_up.store(true, Ordering::Release);
        let unwritten = std::mem::replace(
            &mut *self.lock(),
            Queue {
                stopped: true,
                ..Queue::default()
            },
        );
        Err(PersistError::GivenUp {
            discarded: unwritten.jobs(),
        })
    }

    pub fn reserve_final(&self, state: &SessionPersistence) {
        if !state.reserved.swap(true, Ordering::AcqRel) {
            self.lock().reserved_bytes += FINAL_RESERVE_BYTES;
        }
    }

    pub fn release_final(&self, state: &SessionPersistence) {
        if state.reserved.swap(false, Ordering::AcqRel) {
            let mut queue = self.lock();
            queue.reserved_bytes = queue.reserved_bytes.saturating_sub(FINAL_RESERVE_BYTES);
        }
    }

    pub fn claim(&self, session: &SessionId, state: &Arc<SessionPersistence>) -> bool {
        self.lock().give_to(session, state)
    }

    pub fn removals_done(&self) -> u64 {
        self.lock().removals_done
    }

    pub fn claim_what_was_read(
        &self,
        session: &SessionId,
        state: &Arc<SessionPersistence>,
        removals_before_the_read: u64,
    ) -> Option<bool> {
        let mut queue = self.lock();
        let may_have_changed = queue.writing.as_ref() == Some(session)
            || queue.removals_done != removals_before_the_read;
        (!may_have_changed).then(|| queue.give_to(session, state))
    }

    pub fn wait_for_the_previous_holder(
        &self,
        session: &SessionId,
        wait_until: Instant,
    ) -> Result<(), PersistError> {
        let patience = wait_until.saturating_duration_since(Instant::now());
        let (queue, waited) = self
            .shared
            .written
            .wait_timeout_while(self.lock(), patience, |queue| {
                queue.writing.as_ref() == Some(session)
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(queue);
        if waited.timed_out() {
            return Err(PersistError::Timeout(patience));
        }
        Ok(())
    }

    pub fn submit(&self, record: ManifestRevision) -> Result<(), PersistError> {
        let mut queue = self.lock();
        if queue.stopped {
            return Err(PersistError::Stopped);
        }
        if let Some(answer) = queue.answer_without_writing(&record.session, &record.state) {
            return answer;
        }
        let size = record.bytes();
        match record.class {
            WriteClass::Metadata => {
                if let Some(previous) = queue.metadata.remove(&record.session) {
                    queue.queued_bytes = queue.queued_bytes.saturating_sub(previous.bytes());
                } else {
                    let admitted = queue
                        .queued_bytes
                        .saturating_add(queue.reserved_bytes)
                        .saturating_add(size)
                        <= QUEUE_BUDGET_BYTES;
                    if !admitted {
                        queue.metadata_rejected += 1;
                        let queued = queue.queued_bytes;
                        drop(queue);
                        let error = PersistError::QueueFull {
                            queued,
                            budget: QUEUE_BUDGET_BYTES,
                        };
                        record.state.set_error(Some(error.to_string()));
                        return Err(error);
                    }
                    queue.metadata_order.push_back(record.session.clone());
                }
                queue.queued_bytes += size;
                queue.metadata.insert(record.session.clone(), record);
            }
            WriteClass::Critical => {
                supersede_queued_metadata(&mut queue, &record);
                let admitted = queue.queued_bytes.saturating_add(size) <= QUEUE_BUDGET_BYTES;
                if !admitted {
                    let queued = queue.queued_bytes;
                    drop(queue);
                    let error = PersistError::QueueFull {
                        queued,
                        budget: QUEUE_BUDGET_BYTES,
                    };
                    record.state.set_error(Some(error.to_string()));
                    return Err(error);
                }
                queue.queued_bytes += size;
                queue.ordered.push_back(Job::Manifest(record, None));
            }
            WriteClass::Final => {
                supersede_queued_metadata(&mut queue, &record);
                let admitted = queue.queued_bytes.saturating_add(size) <= QUEUE_BUDGET_BYTES;
                if !admitted {
                    record.state.set_error(Some(
                        "final state is queued for retry: the persistence queue is full"
                            .to_string(),
                    ));
                    retain_pending_final(&mut queue, record);
                } else {
                    queue.queued_bytes += size;
                    queue.ordered.push_back(Job::Manifest(record, None));
                }
            }
        }
        queue.peak_queued_bytes = queue.peak_queued_bytes.max(queue.queued_bytes);
        drop(queue);
        self.shared.wake.notify_one();
        Ok(())
    }

    pub fn submit_and_wait(
        &self,
        record: ManifestRevision,
        deadline: Duration,
    ) -> Result<(), PersistError> {
        self.submit_awaited(record)?.wait(deadline)
    }

    pub fn submit_awaited(&self, record: ManifestRevision) -> Result<QueuedWrite, PersistError> {
        let (tx, rx) = sync_channel(1);
        {
            let mut queue = self.lock();
            if queue.stopped {
                return Err(PersistError::Stopped);
            }
            if let Some(answer) = queue.answer_without_writing(&record.session, &record.state) {
                let _ = tx.send(answer);
                return Ok(QueuedWrite(rx));
            }
            supersede_queued_metadata(&mut queue, &record);
            let size = record.bytes();
            let admitted = queue.queued_bytes.saturating_add(size) <= QUEUE_BUDGET_BYTES;
            if !admitted {
                let error = PersistError::QueueFull {
                    queued: queue.queued_bytes,
                    budget: QUEUE_BUDGET_BYTES,
                };
                record.state.set_error(Some(error.to_string()));
                if record.class == WriteClass::Final {
                    retain_pending_final(&mut queue, record);
                }
                return Err(error);
            }
            queue.queued_bytes += size;
            queue.peak_queued_bytes = queue.peak_queued_bytes.max(queue.queued_bytes);
            queue.ordered.push_back(Job::Manifest(record, Some(tx)));
        }
        self.shared.wake.notify_one();
        Ok(QueuedWrite(rx))
    }

    pub fn remove_and_wait(
        &self,
        session: &SessionId,
        state: &Arc<SessionPersistence>,
        deadline: Duration,
    ) -> Result<(), PersistError> {
        let (tx, rx) = sync_channel(1);
        self.enqueue_remove(session, state, Some(tx))?;
        QueuedWrite(rx).wait(deadline)
    }

    pub fn remove(&self, session: &SessionId, state: &Arc<SessionPersistence>) {
        if let Err(error) = self.enqueue_remove(session, state, None) {
            log::warn!("paneflow-host: the record of session {session} is not deleted: {error}");
        }
    }

    fn enqueue_remove(
        &self,
        session: &SessionId,
        state: &Arc<SessionPersistence>,
        done: Option<Completion>,
    ) -> Result<(), PersistError> {
        state.mark_removed();
        {
            let mut queue = self.lock();
            if queue.stopped {
                return Err(PersistError::Stopped);
            }
            queue.forget_unwritten(session, |holder| Arc::ptr_eq(holder, state));
            queue.ordered.push_back(Job::Remove {
                session: session.clone(),
                state: Arc::clone(state),
                done,
            });
        }
        self.release_final(state);
        self.shared.wake.notify_one();
        Ok(())
    }

    pub fn run_exclusive<T: Send + 'static>(
        &self,
        deadline: Duration,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, PersistError> {
        let (tx, rx) = sync_channel(1);
        let (value_tx, value_rx) = sync_channel(1);
        {
            let mut queue = self.lock();
            if queue.stopped {
                return Err(PersistError::Stopped);
            }
            queue.ordered.push_back(Job::Exclusive {
                run: Box::new(move || {
                    let _ = value_tx.send(job());
                    Ok(())
                }),
                owner: None,
                done: Some(tx),
            });
        }
        self.shared.wake.notify_one();
        QueuedWrite(rx).wait(deadline)?;
        value_rx.try_recv().map_err(|_| PersistError::Stopped)
    }

    #[cfg(test)]
    pub fn spawn_exclusive(&self, job: impl FnOnce() -> Result<(), PersistError> + Send + 'static) {
        self.spawn(None, job);
    }

    pub fn spawn_for(
        &self,
        session: &SessionId,
        state: &Arc<SessionPersistence>,
        job: impl FnOnce() -> Result<(), PersistError> + Send + 'static,
    ) {
        self.spawn(Some((session.clone(), Arc::clone(state))), job);
    }

    fn spawn(
        &self,
        owner: Option<Holder>,
        job: impl FnOnce() -> Result<(), PersistError> + Send + 'static,
    ) {
        {
            let mut queue = self.lock();
            if queue.stopped {
                drop(queue);
                let session =
                    owner.map_or_else(String::new, |(session, _)| format!(" of session {session}"));
                log::warn!(
                    "paneflow-host: a write{session} is not done: {}",
                    PersistError::Stopped
                );
                return;
            }
            queue.ordered.push_back(Job::Exclusive {
                run: Box::new(job),
                owner,
                done: None,
            });
        }
        self.shared.wake.notify_one();
    }

    pub fn drain(&self, deadline: Duration) -> Result<(), Vec<String>> {
        let started = Instant::now();
        {
            requeue_pending_finals(&mut self.lock());
        }
        self.shared.wake.notify_one();
        let (tx, rx) = sync_channel(1);
        {
            let mut queue = self.lock();
            if queue.stopped {
                return Err(vec![PersistError::Stopped.to_string()]);
            }
            queue.ordered.push_back(Job::Barrier(tx));
        }
        self.shared.wake.notify_one();
        let remaining = deadline.saturating_sub(started.elapsed());
        if let Err(error) = QueuedWrite(rx).wait(remaining) {
            return Err(vec![error.to_string()]);
        }
        let queue = self.lock();
        let failures: Vec<String> = queue
            .pending_final
            .values()
            .map(|record| {
                format!(
                    "session {} generation {} revision {} is not durable: {}",
                    record.session,
                    record.generation,
                    record.revision,
                    record.state.error().unwrap_or_default()
                )
            })
            .collect();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures)
        }
    }
}

impl Drop for Persistence {
    fn drop(&mut self) {
        if !self.given_up.load(Ordering::Acquire)
            && let Err(error) = self.end_within(LAST_WRITES_LIMIT)
        {
            log::warn!("paneflow-host: the last writes did not all end: {error}");
        }
    }
}

pub struct QueuedWrite(Receiver<Result<(), PersistError>>);

impl QueuedWrite {
    pub fn wait(&self, deadline: Duration) -> Result<(), PersistError> {
        match self.0.recv_timeout(deadline) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(PersistError::Timeout(deadline)),
            Err(RecvTimeoutError::Disconnected) => Err(PersistError::Stopped),
        }
    }

    pub fn wait_unless_cancelled(
        &self,
        cancelled: &AtomicBool,
    ) -> Option<Result<(), PersistError>> {
        loop {
            if cancelled.load(Ordering::Acquire) {
                return None;
            }
            match self.wait(CANCEL_CHECK_INTERVAL) {
                Err(PersistError::Timeout(_)) => {}
                settled => return Some(settled),
            }
        }
    }
}

fn supersede_queued_metadata(queue: &mut Queue, record: &ManifestRevision) {
    let older = queue
        .metadata
        .get(&record.session)
        .is_some_and(|queued| queued.revision < record.revision);
    if older && let Some(previous) = queue.metadata.remove(&record.session) {
        queue.queued_bytes = queue.queued_bytes.saturating_sub(previous.bytes());
    }
}

fn retain_pending_final(queue: &mut Queue, record: ManifestRevision) {
    if queue
        .answer_without_writing(&record.session, &record.state)
        .is_some()
    {
        return;
    }
    let newer_pending = queue
        .pending_final
        .get(&record.session)
        .is_some_and(|held| held.revision >= record.revision);
    if !newer_pending {
        queue.pending_final.insert(record.session.clone(), record);
    }
}

fn requeue_pending_finals(queue: &mut Queue) {
    for record in std::mem::take(&mut queue.pending_final).into_values() {
        queue.queued_bytes += record.bytes();
        queue.ordered.push_back(Job::Manifest(record, None));
    }
}

fn writer_loop(home: &Path, shared: &Arc<Shared>) {
    let mut prefer_metadata = false;
    let mut retry_at = None;
    loop {
        let mut disk_is_ready = false;
        let next = {
            let mut queue = shared
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                if queue.pending_final.is_empty() {
                    retry_at = None;
                } else if Instant::now()
                    >= *retry_at.get_or_insert_with(|| Instant::now() + RETRY_INTERVAL)
                {
                    retry_at = None;
                    requeue_pending_finals(&mut queue);
                }
                if queue.has_work() && !disk_is_ready {
                    drop(queue);
                    wait_for_the_test_disk();
                    disk_is_ready = true;
                    queue = shared
                        .queue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    continue;
                }
                if let Some(job) = take_next(&mut queue, prefer_metadata) {
                    prefer_metadata = !prefer_metadata;
                    let is_superseded = job
                        .holder()
                        .is_some_and(|(session, state)| queue.has_another_holder(session, state));
                    if !is_superseded {
                        queue.writing = job.holder().map(|(session, _)| session.clone());
                    }
                    break Some((job, is_superseded));
                }
                if queue.stopped {
                    break None;
                }
                queue = match retry_at {
                    Some(due) => {
                        let remaining = due.saturating_duration_since(Instant::now());
                        shared
                            .wake
                            .wait_timeout(queue, remaining)
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .0
                    }
                    None => shared
                        .wake
                        .wait(queue)
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                };
            }
        };
        let Some((job, is_superseded)) = next else {
            return;
        };
        let bytes = job.bytes();
        let removed = match &job {
            Job::Remove { session, state, .. } => Some((session.clone(), Arc::clone(state))),
            _ => None,
        };
        let mut executed = if is_superseded {
            let is_a_live_write = !matches!(job, Job::Remove { .. })
                && job.holder().is_some_and(|(_, state)| !state.is_removed());
            let answer = if is_a_live_write {
                Err(PersistError::Replaced)
            } else {
                Ok(())
            };
            Executed::answering(job.into_completion(), answer)
        } else {
            execute(home, job)
        };
        {
            let mut queue = shared
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.queued_bytes = queue.queued_bytes.saturating_sub(bytes);
            queue.writing = None;
            queue.removals_done += u64::from(removed.is_some() && !is_superseded);
            if let Some((session, state)) = removed
                && !queue.has_another_holder(&session, &state)
            {
                queue.holders.remove(&session);
            }
            if let Some(record) = executed.retained.take() {
                retain_pending_final(&mut queue, record);
            }
        }
        shared.written.notify_all();
        executed.reply();
    }
}

#[cfg(debug_assertions)]
fn wait_for_the_test_disk() {
    let Some(held) = std::env::var_os("PANEFLOW_TEST_HELD_WRITES") else {
        return;
    };
    let give_up = Instant::now() + Duration::from_secs(120);
    while Path::new(&held).exists() && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(debug_assertions))]
fn wait_for_the_test_disk() {}

struct Executed {
    repeats_a_failure: bool,
    retained: Option<ManifestRevision>,
    reply: (Option<Completion>, Result<(), PersistError>),
}

impl Executed {
    fn answering(done: Option<Completion>, result: Result<(), PersistError>) -> Self {
        Self {
            repeats_a_failure: false,
            retained: None,
            reply: (done, result),
        }
    }

    fn reply(self) {
        let Self {
            repeats_a_failure,
            reply: (done, result),
            ..
        } = self;
        let failure = result.as_ref().err().map(ToString::to_string);
        let heard = done.is_some_and(|done| done.send(result).is_ok());
        if let Some(failure) = failure.filter(|_| !heard && !repeats_a_failure) {
            log::warn!("paneflow-host: {failure}");
        }
    }
}

fn take_next(queue: &mut Queue, prefer_metadata: bool) -> Option<Job> {
    let metadata = |queue: &mut Queue| {
        while let Some(session) = queue.metadata_order.pop_front() {
            if let Some(record) = queue.metadata.remove(&session) {
                return Some(Job::Manifest(record, None));
            }
        }
        None
    };
    let barrier_next = matches!(queue.ordered.front(), Some(Job::Barrier(_)));
    if prefer_metadata || barrier_next {
        metadata(queue).or_else(|| queue.ordered.pop_front())
    } else {
        queue.ordered.pop_front().or_else(|| metadata(queue))
    }
}

fn execute(home: &Path, job: Job) -> Executed {
    match job {
        Job::Manifest(record, done) => {
            let result = write_revision(home, &record);
            let known_failure = record.state.error();
            let repeats_a_failure = known_failure.is_some()
                && known_failure == result.as_ref().err().map(ToString::to_string);
            let retained = match &result {
                Ok(()) => {
                    record.state.set_error(None);
                    None
                }
                Err(error) => {
                    record.state.set_error(Some(error.to_string()));
                    (record.class == WriteClass::Final).then_some(record)
                }
            };
            Executed {
                repeats_a_failure,
                retained,
                ..Executed::answering(done, result)
            }
        }
        Job::Remove {
            session,
            state,
            done,
        } => {
            let path = manifest::manifest_path(home, &session);
            let result = match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(PersistError::Storage(format!(
                    "cannot delete the manifest of {session}: {error}"
                ))),
            };
            manifest::remove_session_data(home, &session);
            state.set_error(result.as_ref().err().map(ToString::to_string));
            Executed::answering(done, result)
        }
        Job::Exclusive { run, done, .. } => Executed::answering(done, run()),
        Job::Barrier(done) => Executed::answering(Some(done), Ok(())),
    }
}

fn write_revision(home: &Path, record: &ManifestRevision) -> Result<(), PersistError> {
    if record.state.is_removed() {
        return Ok(());
    }
    if record.revision < record.state.written_revision() {
        return Ok(());
    }
    let durable = record.class != WriteClass::Metadata;
    manifest::write_manifest_bytes(home, &record.session, &record.manifest, durable).map_err(
        |error| {
            PersistError::Storage(format!(
                "cannot write the manifest of {}: {error}",
                record.session
            ))
        },
    )?;
    if let Some(seed) = &record.seed {
        match manifest::write_hook_seed(home, &record.session, seed, durable) {
            Ok(_) => record.state.seed_skipped.store(false, Ordering::Release),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !record.state.seed_skipped.swap(true, Ordering::AcqRel) {
                    log::warn!(
                        "paneflow-host: the hook seed of session {} is not kept: {error}",
                        record.session
                    );
                }
            }
            Err(error) => return Err(PersistError::Storage(format!("hook seed: {error}"))),
        }
    }
    record
        .state
        .written
        .fetch_max(record.revision, Ordering::AcqRel);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{MANIFEST_SCHEMA_VERSION, SessionLaunch, SessionLifecycle};
    use paneflow_config::schema::HostInstanceToken;

    const METADATA_FLUSH_BOUND: Duration = Duration::from_millis(250);
    const CRITICAL_DEADLINE: Duration = crate::HostTimings::DEFAULT.critical_write_deadline;

    fn sample(session: &SessionId, title: &str) -> SessionManifest {
        SessionManifest {
            schema: MANIFEST_SCHEMA_VERSION,
            session: session.clone(),
            workspace: None,
            generation: SessionGeneration::FIRST,
            host_instance: HostInstanceToken::new(),
            cwd: "/work".to_string(),
            launch: SessionLaunch {
                shell: "/bin/sh".to_string(),
                args: vec![],
                env: BTreeMap::new(),
                unset_env: Vec::new(),
                cols: 80,
                rows: 24,
                sandbox: false,
                sandbox_unix_scope: false,
                sandbox_folder: None,
                drawn: false,
                host: None,
                profile: Default::default(),
            },
            lifecycle: SessionLifecycle::Running,
            process: None,
            process_session: None,
            name: None,
            title: Some(title.to_string()),
            current_cwd: None,
            last_hook: None,
            hook_revision: 0,
            generation_started_at_ms: None,
            declared_status: None,
            program_status_capable: false,
            program_status_reported: false,
            facts: Default::default(),
            runtime: None,
            final_output: None,
            program_resume: Default::default(),
            host_protocol_version: crate::protocol::HOST_PROTOCOL_VERSION,
            host_build_id: crate::protocol::host_build_id(),
            created_at_ms: 1,
            updated_at_ms: 2,
        }
    }

    fn encode(
        manifest: &SessionManifest,
        state: &Arc<SessionPersistence>,
        class: WriteClass,
    ) -> ManifestRevision {
        ManifestRevision::encode(manifest, state.next_revision(), state, class).unwrap()
    }

    fn hold_the_writer(service: &Persistence) -> SyncSender<()> {
        let (entered, under_way) = sync_channel(1);
        let (release, held) = sync_channel::<()>(0);
        service.spawn_exclusive(move || {
            let _ = entered.send(());
            let _ = held.recv();
            Ok(())
        });
        under_way.recv_timeout(CRITICAL_DEADLINE).unwrap();
        release
    }

    fn stored_title(home: &Path, session: &SessionId) -> Option<String> {
        manifest::read_manifest(&manifest::manifest_path(home, session))
            .ok()
            .and_then(|manifest| manifest.title)
    }

    #[test]
    fn metadata_revisions_coalesce_to_the_latest_and_a_critical_barrier_completes() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        for index in 0..200 {
            let record = encode(
                &sample(&session, &format!("title {index}")),
                &state,
                WriteClass::Metadata,
            );
            service.submit(record).unwrap();
        }
        let record = encode(
            &sample(&session, "final title"),
            &state,
            WriteClass::Critical,
        );
        service.submit_and_wait(record, CRITICAL_DEADLINE).unwrap();
        assert_eq!(
            stored_title(home.path(), &session).as_deref(),
            Some("final title")
        );
        let report = service.report();
        assert_eq!(report.queued_bytes, 0);
        assert!(report.peak_queued_bytes <= 2 * 64 * 1024);
        assert_eq!(state.error(), None);
    }

    #[test]
    fn executing_a_job_leaves_its_reply_to_the_writer_until_the_queue_is_settled() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let record = encode(&sample(&session, "critical"), &state, WriteClass::Critical);
        let (done, answer) = sync_channel(1);
        let executed = execute(home.path(), Job::Manifest(record, Some(done)));
        assert!(answer.try_recv().is_err());
        assert_eq!(
            stored_title(home.path(), &session).as_deref(),
            Some("critical")
        );
        executed.reply();
        assert!(matches!(answer.try_recv(), Ok(Ok(()))));
    }

    #[test]
    fn a_critical_revision_supersedes_the_metadata_revision_queued_for_its_session() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let (entered, writer_blocked) = sync_channel(1);
        let (release, gate) = sync_channel::<()>(0);
        service.spawn_exclusive(move || {
            let _ = entered.send(());
            let _ = gate.recv();
            Ok(())
        });
        writer_blocked.recv_timeout(CRITICAL_DEADLINE).unwrap();
        service
            .submit(encode(
                &sample(&session, "stale"),
                &state,
                WriteClass::Metadata,
            ))
            .unwrap();
        let critical = encode(&sample(&session, "current"), &state, WriteClass::Critical);
        let critical_bytes = critical.bytes();
        service.submit(critical).unwrap();
        let report = service.report();
        assert_eq!(report.queued_jobs, 1);
        assert_eq!(report.queued_bytes, critical_bytes);
        drop(release);
        service.drain(CRITICAL_DEADLINE).unwrap();
        assert_eq!(
            stored_title(home.path(), &session).as_deref(),
            Some("current")
        );
        assert_eq!(service.report().queued_bytes, 0);
    }

    #[test]
    fn an_older_revision_queued_behind_a_newer_one_never_regresses_the_file() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let older = encode(&sample(&session, "older"), &state, WriteClass::Critical);
        let newer = encode(&sample(&session, "newer"), &state, WriteClass::Critical);
        service.submit(newer).unwrap();
        service.submit_and_wait(older, CRITICAL_DEADLINE).unwrap();
        assert_eq!(
            stored_title(home.path(), &session).as_deref(),
            Some("newer")
        );
        assert_eq!(state.written_revision(), 2);
    }

    #[test]
    fn a_revision_queued_before_removal_cannot_resurrect_the_record() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let data_dir = paneflow_home::host_session_data_dir_in(home.path(), session.as_str());
        std::fs::create_dir_all(&data_dir).unwrap();
        let first = encode(&sample(&session, "first"), &state, WriteClass::Critical);
        service.submit_and_wait(first, CRITICAL_DEADLINE).unwrap();
        let late = encode(&sample(&session, "late"), &state, WriteClass::Metadata);
        service
            .remove_and_wait(&session, &state, CRITICAL_DEADLINE)
            .unwrap();
        service.submit(late).unwrap();
        let after = encode(&sample(&session, "after"), &state, WriteClass::Final);
        service.submit(after).unwrap();
        service.drain(CRITICAL_DEADLINE).unwrap();
        assert!(!manifest::manifest_path(home.path(), &session).exists());
        assert!(!data_dir.exists());
    }

    #[test]
    fn nothing_queued_for_a_dropped_record_touches_the_files_of_the_one_that_follows_it() {
        for is_removed_before_the_claim in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let service = Persistence::start(home.path()).unwrap();
            let session = SessionId::new();
            let [old, new] = [(); 2].map(|()| Arc::new(SessionPersistence::default()));
            let data_dir = paneflow_home::host_session_data_dir_in(home.path(), session.as_str());
            std::fs::create_dir_all(&data_dir).unwrap();
            let (release, held) = sync_channel::<()>(0);
            service.spawn_exclusive(move || {
                let _ = held.recv();
                Ok(())
            });
            for class in [
                WriteClass::Critical,
                WriteClass::Final,
                WriteClass::Metadata,
            ] {
                service
                    .submit(encode(&sample(&session, "old"), &old, class))
                    .unwrap();
            }
            let text = data_dir.join("text-of-the-old-record");
            let written = text.clone();
            service.spawn_for(&session, &old, move || {
                std::fs::write(written, "old")
                    .map_err(|error| PersistError::Storage(error.to_string()))
            });
            if is_removed_before_the_claim {
                service.remove(&session, &old);
            }
            assert_eq!(service.claim(&session, &new), is_removed_before_the_claim);
            let handoff = data_dir.join("handoff");
            std::fs::write(&handoff, "new").unwrap();
            service
                .submit(encode(&sample(&session, "new"), &new, WriteClass::Metadata))
                .unwrap();
            if !is_removed_before_the_claim {
                service.remove(&session, &old);
            }
            service
                .submit(encode(
                    &sample(&session, "late"),
                    &old,
                    WriteClass::Metadata,
                ))
                .unwrap();
            drop(release);
            service.drain(CRITICAL_DEADLINE).unwrap();
            assert_eq!(stored_title(home.path(), &session).as_deref(), Some("new"));
            assert!(handoff.exists() && !text.exists());
            assert_eq!(service.report().queued_bytes, 0);
            service
                .remove_and_wait(&session, &new, CRITICAL_DEADLINE)
                .unwrap();
            assert!(!data_dir.exists());
        }
    }

    #[test]
    fn a_new_record_waits_for_the_write_already_under_way_for_the_one_it_replaces() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let [old, new] = [(); 2].map(|()| Arc::new(SessionPersistence::default()));
        let (entered, under_way) = sync_channel(1);
        let (release, held) = sync_channel::<()>(0);
        service.spawn_for(&session, &old, move || {
            let _ = entered.send(());
            let _ = held.recv();
            Ok(())
        });
        under_way.recv_timeout(CRITICAL_DEADLINE).unwrap();
        service.claim(&session, &new);
        let waited = service.wait_for_the_previous_holder(&session, Instant::now());
        assert!(
            matches!(waited, Err(PersistError::Timeout(_))),
            "{waited:?}"
        );
        drop(release);
        service
            .wait_for_the_previous_holder(&session, Instant::now() + CRITICAL_DEADLINE)
            .unwrap();
    }

    #[test]
    fn a_failed_final_revision_is_retained_and_retried_after_storage_recovers() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let path = manifest::manifest_path(home.path(), &session);
        std::fs::create_dir_all(&path).unwrap();
        let record = encode(&sample(&session, "final"), &state, WriteClass::Final);
        service.submit(record).unwrap();
        let failures = service.drain(CRITICAL_DEADLINE).unwrap_err();
        assert_eq!(failures.len(), 1);
        assert!(state.error().is_some());
        assert_eq!(service.report().pending_final_revisions, 1);
        std::fs::remove_dir(&path).unwrap();
        service.drain(CRITICAL_DEADLINE).unwrap();
        assert_eq!(
            stored_title(home.path(), &session).as_deref(),
            Some("final")
        );
        assert_eq!(state.error(), None);
        assert_eq!(service.report().pending_final_revisions, 0);
    }

    #[test]
    fn a_failed_final_revision_is_retried_while_another_session_keeps_writing() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let path = manifest::manifest_path(home.path(), &session);
        std::fs::create_dir_all(&path).unwrap();
        let refused = service.submit_and_wait(
            encode(&sample(&session, "final"), &state, WriteClass::Final),
            CRITICAL_DEADLINE,
        );
        assert!(
            matches!(refused, Err(PersistError::Storage(_))),
            "{refused:?}"
        );
        std::fs::remove_dir(&path).unwrap();
        let busy = SessionId::new();
        let busy_state = Arc::new(SessionPersistence::default());
        let deadline = Instant::now() + RETRY_INTERVAL * 4;
        while stored_title(home.path(), &session).is_none() {
            assert!(
                Instant::now() < deadline,
                "the kept revision was never retried"
            );
            service
                .submit(encode(
                    &sample(&busy, "busy"),
                    &busy_state,
                    WriteClass::Metadata,
                ))
                .unwrap();
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(service.report().pending_final_revisions, 0);
    }

    #[test]
    fn a_stalled_exclusive_job_times_out_the_waiter_without_losing_the_queue() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        service.spawn_exclusive(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            Ok(())
        });
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let record = encode(
            &sample(&session, "after stall"),
            &state,
            WriteClass::Critical,
        );
        let stalled = service.submit_and_wait(record, Duration::from_millis(100));
        assert!(matches!(stalled, Err(PersistError::Timeout(_))));
        release_tx.send(()).unwrap();
        service.drain(CRITICAL_DEADLINE).unwrap();
        assert_eq!(
            stored_title(home.path(), &session).as_deref(),
            Some("after stall")
        );
    }

    #[test]
    fn a_final_revision_awaited_on_a_full_queue_is_retained_until_the_queue_drains() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        service.spawn_exclusive(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(30));
            Ok(())
        });
        let filler = "x".repeat(QUEUE_BUDGET_BYTES / 16);
        let mut admitted = 0;
        while service
            .submit(ManifestRevision {
                manifest: filler.clone().into_bytes(),
                ..encode(
                    &sample(&SessionId::new(), "filler"),
                    &Arc::new(SessionPersistence::default()),
                    WriteClass::Critical,
                )
            })
            .is_ok()
        {
            admitted += 1;
            assert!(admitted <= 16, "the queue never filled");
        }
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let refused = service.submit_and_wait(
            encode(&sample(&session, "refused"), &state, WriteClass::Final),
            CRITICAL_DEADLINE,
        );
        assert!(
            matches!(refused, Err(PersistError::QueueFull { .. })),
            "{refused:?}"
        );
        release_tx.send(()).unwrap();
        service.drain(Duration::from_secs(30)).unwrap();
        assert!(manifest::manifest_path(home.path(), &session).is_file());
        assert_eq!(state.error(), None);
    }

    #[test]
    fn the_record_of_a_removed_session_never_keeps_the_server_from_stopping() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        service.spawn_exclusive(move || {
            held_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(30));
            Ok(())
        });
        held_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        service.remove(&session, &state);
        let drained = std::thread::scope(|scope| {
            let stopping = scope.spawn(|| service.drain(Duration::from_secs(30)));
            let deadline = Instant::now() + Duration::from_secs(30);
            while service.report().queued_jobs < 2 {
                assert!(Instant::now() < deadline, "the stop never waits its turn");
                std::thread::sleep(Duration::from_millis(5));
            }
            let unwritten = encode(&sample(&session, "gone"), &state, WriteClass::Final);
            retain_pending_final(&mut service.lock(), unwritten);
            release_tx.send(()).unwrap();
            stopping.join().unwrap()
        });
        assert_eq!(drained, Ok(()));
        assert!(!manifest::manifest_path(home.path(), &session).exists());
    }

    #[test]
    fn a_write_still_under_way_ends_before_the_service_does() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let release = hold_the_writer(&service);
        service
            .submit(encode(
                &sample(&session, "late"),
                &state,
                WriteClass::Metadata,
            ))
            .unwrap();
        let folder = home.path().to_path_buf();
        let named = session.clone();
        let stopping = std::thread::spawn(move || {
            drop(service);
            stored_title(&folder, &named)
        });
        let deadline = Instant::now() + Duration::from_millis(300);
        while !stopping.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(release);
        assert_eq!(stopping.join().unwrap().as_deref(), Some("late"));
    }

    #[test]
    fn a_stuck_write_outlives_the_service_with_its_owner_and_nothing_follows_it() {
        let home = tempfile::tempdir().unwrap();
        let owner = Arc::new(());
        let owned = Arc::downgrade(&owner);
        let service = Persistence::start_owning(home.path(), owner).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let release = hold_the_writer(&service);
        let queued = service
            .submit_awaited(encode(
                &sample(&session, "late"),
                &state,
                WriteClass::Critical,
            ))
            .unwrap();
        let limit = Duration::from_millis(50);
        assert_eq!(
            service.end_within(limit),
            Err(PersistError::GivenUp { discarded: 1 })
        );
        assert_eq!(queued.wait(CRITICAL_DEADLINE), Err(PersistError::Stopped));
        drop(service);
        assert!(
            owned.upgrade().is_some(),
            "the stuck write still owns the home"
        );
        drop(release);
        let deadline = Instant::now() + Duration::from_secs(30);
        while owned.upgrade().is_some() {
            assert!(Instant::now() < deadline, "the writer never ends");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(stored_title(home.path(), &session), None);
    }

    #[test]
    fn metadata_admission_respects_the_byte_budget_and_reservations() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        service.spawn_exclusive(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(30));
            Ok(())
        });
        let mut states = Vec::new();
        let mut rejected = 0;
        for _ in 0..(QUEUE_BUDGET_BYTES / FINAL_RESERVE_BYTES - 1) {
            let session = SessionId::new();
            let state = Arc::new(SessionPersistence::default());
            service.reserve_final(&state);
            let record = encode(&sample(&session, "queued"), &state, WriteClass::Metadata);
            if service.submit(record).is_err() {
                rejected += 1;
            }
            states.push(state);
        }
        let report = service.report();
        assert!(rejected > 0, "the budget was never reached: {report:?}");
        assert!(report.queued_bytes <= QUEUE_BUDGET_BYTES);
        assert_eq!(report.metadata_rejected, rejected);
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let record = encode(
            &sample(&session, "over budget"),
            &state,
            WriteClass::Metadata,
        );
        assert!(matches!(
            service.submit(record),
            Err(PersistError::QueueFull { .. })
        ));
        assert!(state.error().is_some());
        release_tx.send(()).unwrap();
        service.drain(Duration::from_secs(30)).unwrap();
        assert_eq!(service.report().queued_bytes, 0);
    }

    #[test]
    fn a_metadata_write_starts_within_the_flush_bound() {
        let home = tempfile::tempdir().unwrap();
        let service = Persistence::start(home.path()).unwrap();
        let session = SessionId::new();
        let state = Arc::new(SessionPersistence::default());
        let started = Instant::now();
        let record = encode(&sample(&session, "prompt"), &state, WriteClass::Metadata);
        service.submit(record).unwrap();
        while stored_title(home.path(), &session).is_none() {
            assert!(
                started.elapsed() < METADATA_FLUSH_BOUND,
                "the flush did not start within {METADATA_FLUSH_BOUND:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
