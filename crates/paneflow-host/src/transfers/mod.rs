use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::methods::terminal_files::{
    DROP, Dropped, DroppedItem, DroppedKind, ItemToSend, LARGEST_BATCH, LARGEST_FILE,
    MOST_ITEMS_DROPPED, MOST_KEPT, UPLOAD, UploadParams, UploadReady,
};
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_files::{Budget, Destination, Parked, Problem, ROOM_LEFT_FREE, Reason, Share, Staged};
use paneflow_wire::bytes::{ByteStream, EndCode};
use paneflow_wire::{ApiError, ErrorCode};

use crate::far::Far;
use crate::host::{SessionHost, WriteTarget};
use crate::input_parts::Part;
use crate::protocol::InputOrigin;

pub(crate) mod far;
mod kept;
mod names;
mod quoting;
mod read;
mod shell;
mod streams;

use kept::{Kept, KeptFolder, Root};
pub use read::without_the_slash_of_a_url;
pub(crate) use read::{download_begin, list_dir};
use shell::Shown;

pub(crate) fn is_a_shell(program: &str) -> bool {
    quoting::Quoting::of_shell(program).is_some()
}

const WAITING_AT_ONCE: usize = 16;
const BATCHES_REMEMBERED: usize = 256;
const KEPT_BESIDE_A_NAME: usize = 1024 + Parked::MOST_MEMORY;
const COPIES_OF_A_PATH: usize = 8;
const JOURNAL: &str = "terminal-copies";

#[derive(Debug, Clone, Copy)]
pub struct TransferLimits {
    pub file: u64,
    pub batch: u64,
    pub kept: u64,
    pub left_free: u64,
    pub waits: Duration,
}

impl Default for TransferLimits {
    fn default() -> Self {
        Self {
            file: LARGEST_FILE,
            batch: LARGEST_BATCH,
            kept: MOST_KEPT,
            left_free: ROOM_LEFT_FREE,
            waits: Duration::from_secs(60),
        }
    }
}

pub(crate) struct Asker {
    pub(crate) client_id: String,
    pub(crate) name: String,
    pub(crate) origin: InputOrigin,
}

pub(crate) struct Target {
    pub(crate) session: SessionId,
    pub(crate) generation: SessionGeneration,
    pub(crate) surface: u64,
}

#[derive(Debug)]
struct Ended {
    code: EndCode,
    why: String,
}

impl Ended {
    fn new(code: EndCode, why: impl Into<String>) -> Self {
        Self {
            code,
            why: why.into(),
        }
    }
}

impl From<Problem> for Ended {
    fn from(problem: Problem) -> Self {
        let code = match problem.reason {
            Reason::NoSpace | Reason::Busy => EndCode::ResourceExhausted,
            Reason::BadName | Reason::BadPath | Reason::Unsupported => EndCode::Policy,
            _ => EndCode::Internal,
        };
        Self::new(code, problem.message)
    }
}

pub(super) fn refused(problem: Problem) -> ApiError {
    let code = match problem.reason {
        Reason::NotFound => ErrorCode::NotFound,
        Reason::NoSpace => ErrorCode::TooLarge,
        Reason::Exists | Reason::Busy => ErrorCode::Conflict,
        Reason::AccessDenied => ErrorCode::Refused,
        Reason::Failed | Reason::Changed => ErrorCode::Internal,
        _ => ErrorCode::BadRequest,
    };
    let data = serde_json::json!({"reason": problem.reason});
    ApiError::new(code, problem.message).with_data(Some(data))
}

fn bad(why: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, why)
}

fn too_large(why: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::TooLarge, why)
}

fn conflict(why: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, why)
}

fn host_failed(error: crate::HostError) -> ApiError {
    crate::server::api_lane::host_failure(error)
}

enum Place {
    Kept(Arc<KeptFolder>),
    Shell(PathBuf),
}

impl Place {
    fn folder(&self) -> &Path {
        match self {
            Self::Kept(kept) => kept.folder().path(),
            Self::Shell(folder) => folder,
        }
    }
}

enum Slot {
    Expected,
    Here(PathBuf),
    Staged(Box<Parked>),
}

struct Batch {
    asker: Asker,
    target: Target,
    slots: Vec<Slot>,
    into: Option<Arc<Destination>>,
    place: Place,
    share: Arc<Share>,
    size: u64,
    running: Vec<Weak<ByteStream>>,
    until: Instant,
}

impl Batch {
    fn is_whole(&self) -> bool {
        !self.slots.iter().any(|slot| matches!(slot, Slot::Expected))
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct BatchKey {
    client: String,
    id: String,
}

enum Expected {
    Upload {
        batch: BatchKey,
        index: usize,
        name: String,
        size: u64,
    },
    Item {
        batch: BatchKey,
        index: usize,
        name: String,
        size: u64,
        kind: DroppedKind,
    },
    File {
        file: std::fs::File,
        size: u64,
        share: Arc<Share>,
    },
    Far {
        far: Arc<Far>,
        reference: String,
        share: Arc<Share>,
    },
}

impl Expected {
    fn batch(&self) -> Option<&BatchKey> {
        match self {
            Self::Upload { batch, .. } | Self::Item { batch, .. } => Some(batch),
            Self::File { .. } | Self::Far { .. } => None,
        }
    }
}

struct Waiting {
    client: String,
    session: SessionId,
    surface: u64,
    until: Instant,
    expected: Expected,
}

fn is_a_ref(reference: &str, kind: &str) -> bool {
    reference.strip_prefix(kind).is_some_and(|id| {
        uuid::Uuid::try_parse(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == id)
    })
}

impl Waiting {
    fn is_for(&self, surface: u64, client: &str) -> bool {
        self.surface == surface && self.client == client
    }
}

#[derive(Default)]
struct Table {
    waiting: HashMap<String, Waiting>,
    batches: HashMap<BatchKey, Batch>,
    ended: VecDeque<BatchKey>,
    kept: HashMap<SessionId, Arc<Kept>>,
    expiring: bool,
}

impl Table {
    fn end_batch(&mut self, key: &BatchKey) -> Option<Batch> {
        let batch = self.batches.remove(key)?;
        self.waiting
            .retain(|_, waiting| waiting.expected.batch() != Some(key));
        if self.ended.len() == BATCHES_REMEMBERED {
            self.ended.pop_front();
        }
        self.ended.push_back(key.clone());
        Some(batch)
    }

    fn expire(&mut self, now: Instant) -> Vec<Batch> {
        self.waiting
            .retain(|_, waiting| waiting.expected.batch().is_some() || waiting.until > now);
        let late: Vec<BatchKey> = self
            .batches
            .iter_mut()
            .filter_map(|(key, batch)| {
                batch.running.retain(|stream| stream.strong_count() > 0);
                (batch.running.is_empty() && batch.until <= now).then(|| key.clone())
            })
            .collect();
        late.iter().filter_map(|key| self.end_batch(key)).collect()
    }

    fn next_expiry(&self) -> Option<Instant> {
        let waiting = self.waiting.values().map(|waiting| waiting.until);
        let batches = self.batches.values().map(|batch| batch.until);
        waiting.chain(batches).min()
    }

    fn check_ref(&self, reference: &str, kind: &str, client: &str) -> Result<(), ApiError> {
        if !is_a_ref(reference, kind) {
            return Err(bad(format!(
                "ref must be {kind} followed by a UUID in lowercase"
            )));
        }
        if self.waiting.contains_key(reference) {
            return Err(conflict(format!(
                "{reference} already waits for its stream"
            )));
        }
        let waiting = self.waiting.iter().filter(|(reference, waiting)| {
            waiting.client == client && !reference.starts_with(DROP)
        });
        if waiting.count() >= WAITING_AT_ONCE {
            return Err(conflict(format!(
                "{WAITING_AT_ONCE} files already wait for their stream; open one of them first"
            )));
        }
        Ok(())
    }
}

pub(crate) struct Transfers {
    table: Mutex<Table>,
    changed: Condvar,
    budget: Arc<Budget>,
    root: Root,
    journal: PathBuf,
    limits: Mutex<TransferLimits>,
}

impl Transfers {
    pub(crate) fn new(home: &Path) -> Self {
        let root = Root::of(home);
        let journal = home.join(JOURNAL);
        let kept = root.left_by_an_earlier_server();
        let cut = paneflow_files::left_behind(&journal);
        let budget = Arc::new(Budget::default());
        if !kept.is_empty() || !cut.is_empty() {
            let sweep_budget = Arc::clone(&budget);
            let spawned = std::thread::Builder::new()
                .name("paneflow-transfers-sweep".into())
                .spawn(move || {
                    kept.iter()
                        .for_each(|folder| kept::remove(folder, &sweep_budget));
                    paneflow_files::sweep(cut, &sweep_budget);
                });
            if let Err(error) = spawned {
                log::warn!("paneflow-host: earlier files of terminals stay: {error}");
            }
        }
        Self {
            table: Mutex::default(),
            changed: Condvar::new(),
            budget,
            root,
            journal,
            limits: Mutex::default(),
        }
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn limits(&self) -> TransferLimits {
        *self.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn limit(&self, limits: TransferLimits) {
        *self.limits.lock().unwrap_or_else(PoisonError::into_inner) = limits;
    }

    pub(crate) fn budget(&self) -> &Arc<Budget> {
        &self.budget
    }

    fn waits_ms(&self) -> u64 {
        u64::try_from(self.limits().waits.as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn forget(&self, session: &SessionId) {
        let ended: Vec<Batch> = {
            let mut table = self.table();
            table.kept.remove(session);
            table
                .waiting
                .retain(|_, waiting| waiting.session != *session);
            let keys: Vec<BatchKey> = table
                .batches
                .iter()
                .filter(|(_, batch)| batch.target.session == *session)
                .map(|(key, _)| key.clone())
                .collect();
            keys.iter().filter_map(|key| table.end_batch(key)).collect()
        };
        for batch in ended {
            stop(batch, EndCode::SurfaceClosed);
        }
        self.root.forget(session, &self.budget);
    }

    pub(crate) fn reserved_for(
        &self,
        reference: &str,
        surface: u64,
        client: &str,
    ) -> Option<SessionId> {
        let table = self.table();
        let waiting = table.waiting.get(reference)?;
        waiting
            .is_for(surface, client)
            .then(|| waiting.session.clone())
    }

    pub(crate) fn client_left(&self, client: &str) {
        let ended: Vec<Batch> = {
            let mut table = self.table();
            table.waiting.retain(|_, waiting| waiting.client != client);
            let keys: Vec<BatchKey> = table
                .batches
                .keys()
                .filter(|key| key.client == client)
                .cloned()
                .collect();
            keys.iter().filter_map(|key| table.end_batch(key)).collect()
        };
        for batch in ended {
            stop(batch, EndCode::Aborted);
        }
    }

    fn reserve_far(
        host: &Arc<SessionHost>,
        client: &str,
        target: &Target,
        reference: String,
        far: &Arc<Far>,
        share: &Arc<Share>,
    ) -> Result<(), ApiError> {
        let transfers = host.transfers();
        let until = Instant::now() + transfers.limits().waits;
        let mut table = transfers.table();
        if table.waiting.contains_key(&reference) {
            return Err(conflict(format!(
                "{reference} already waits for its stream"
            )));
        }
        table.waiting.insert(
            reference.clone(),
            Waiting {
                client: client.to_owned(),
                session: target.session.clone(),
                surface: target.surface,
                until,
                expected: Expected::Far {
                    far: Arc::clone(far),
                    reference,
                    share: Arc::clone(share),
                },
            },
        );
        Self::watch(host, &mut table);
        Ok(())
    }

    fn expire(host: &Weak<SessionHost>) {
        while let Some(host) = host.upgrade() {
            let transfers = host.transfers();
            let mut table = transfers.table();
            let now = Instant::now();
            let late = table.expire(now);
            let Some(next) = table.next_expiry() else {
                table.expiring = false;
                drop(table);
                drop(late);
                return;
            };
            let wait = next
                .saturating_duration_since(now)
                .clamp(Duration::from_millis(50), Duration::from_secs(1));
            let table = transfers
                .changed
                .wait_timeout(table, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            drop(table);
            drop(late);
        }
    }

    fn watch(host: &Arc<SessionHost>, table: &mut Table) {
        if !table.expiring {
            let weak = Arc::downgrade(host);
            table.expiring = std::thread::Builder::new()
                .name("paneflow-transfers-expiry".into())
                .spawn(move || Self::expire(&weak))
                .is_ok();
        }
    }
}

fn stop(batch: Batch, code: EndCode) {
    for stream in batch.running.iter().filter_map(Weak::upgrade) {
        stream.end(code);
    }
}

fn check_place(place: &Place, size: u64, limits: &TransferLimits) -> Result<(), Problem> {
    Destination::find(place.folder(), true, 1)?.check(size, limits.left_free, false)
}

fn kept_place(host: &SessionHost, session: &SessionId) -> Result<Place, ApiError> {
    host.transfers()
        .root
        .new_folder(session, Arc::clone(&host.transfers().budget))
        .map(|folder| Place::Kept(Arc::new(folder)))
        .map_err(|error| {
            refused(Problem::of(
                &error,
                "the folder for the files of a terminal",
            ))
        })
}

fn share_for(transfers: &Transfers, bytes: usize) -> Result<Arc<Share>, ApiError> {
    let share = transfers.budget.share();
    share
        .and_then(|share| share.take(bytes).map(|()| Arc::new(share)))
        .map_err(|full| refused(full.into()))
}

pub(crate) fn upload_begin(
    host: &Arc<SessionHost>,
    asker: Asker,
    target: Target,
    asked: UploadParams,
) -> Result<UploadReady, ApiError> {
    let transfers = host.transfers();
    let limits = transfers.limits();
    let name = names::of_an_upload(&asked.name).map_err(bad)?;
    let (id, index, count) = match (asked.batch, asked.index, asked.count) {
        (None, None, None) => (asked.reference.clone(), 0, 1),
        (Some(batch), Some(index), Some(count)) => {
            if uuid::Uuid::try_parse(&batch).is_err() {
                return Err(bad("batch must be a UUID"));
            }
            (batch, index as usize, count as usize)
        }
        _ => return Err(bad("give batch, index and count together, or none of them")),
    };
    if count == 0 || count > MOST_ITEMS_DROPPED || index >= count {
        return Err(bad(format!(
            "count must be from 1 to {MOST_ITEMS_DROPPED}, and index below it"
        )));
    }
    if asked.size > limits.file {
        return Err(too_large(format!(
            "{name:?} has {} bytes, and a file may have at most {}",
            asked.size, limits.file
        )));
    }
    let key = BatchKey {
        client: asker.client_id.clone(),
        id,
    };
    let is_new = !transfers.table().batches.contains_key(&key);
    let fresh = is_new
        .then(|| {
            let share = share_for(transfers, count * KEPT_BESIDE_A_NAME)?;
            Ok::<_, ApiError>((kept_place(host, &target.session)?, share))
        })
        .transpose()?;
    let mut table = transfers.table();
    table.check_ref(&asked.reference, UPLOAD, &asker.client_id)?;
    if table.ended.contains(&key) {
        return Err(conflict(
            "this batch has ended; start a new batch with a new UUID",
        ));
    }
    let until = Instant::now() + limits.waits;
    if let Some((place, share)) = fresh.filter(|_| !table.batches.contains_key(&key)) {
        check_place(&place, asked.size, &limits).map_err(refused)?;
        table.batches.insert(
            key.clone(),
            Batch {
                asker,
                target: target.copy(),
                into: None,
                place,
                share,
                slots: (0..count).map(|_| Slot::Expected).collect(),
                size: 0,
                running: Vec::new(),
                until,
            },
        );
    }
    let taken = table.waiting.values().any(|waiting| {
        matches!(&waiting.expected, Expected::Upload { batch, index: at, .. } if *batch == key && *at == index)
    });
    let Some(batch) = table.batches.get_mut(&key) else {
        return Err(conflict("this batch has just ended; start a new one"));
    };
    if batch.target.session != target.session || batch.slots.len() != count {
        return Err(bad("the files of a batch share its terminal and its count"));
    }
    if taken || !matches!(batch.slots[index], Slot::Expected) {
        return Err(conflict(format!("the batch already has its file {index}")));
    }
    let size = batch.size.saturating_add(asked.size);
    let fits = if let Err(full) = batch
        .share
        .take(COPIES_OF_A_PATH * (batch.place.folder().as_os_str().len() + name.len()))
    {
        Err(refused(full.into()))
    } else if size > limits.batch {
        Err(too_large(format!(
            "the files take {size} bytes together, and a batch may have at most {}",
            limits.batch
        )))
    } else {
        check_place(&batch.place, size, &limits).map_err(refused)
    };
    if let Err(error) = fits {
        let ended = table.end_batch(&key);
        drop(table);
        if let Some(batch) = ended {
            stop(batch, EndCode::Aborted);
        }
        return Err(error);
    }
    batch.size = size;
    batch.until = until;
    let client = key.client.clone();
    table.waiting.insert(
        asked.reference,
        Waiting {
            client,
            session: target.session,
            surface: target.surface,
            until,
            expected: Expected::Upload {
                batch: key,
                index,
                name,
                size: asked.size,
            },
        },
    );
    Transfers::watch(host, &mut table);
    Ok(UploadReady {
        expires_in_ms: transfers.waits_ms(),
    })
}

impl Target {
    fn copy(&self) -> Self {
        Self {
            session: self.session.clone(),
            generation: self.generation,
            surface: self.surface,
        }
    }
}

struct Wanted {
    index: usize,
    name: String,
    size: u64,
    kind: DroppedKind,
}

enum Item {
    Here(PathBuf),
    Wanted(Wanted),
}

fn last_part(path: &str) -> Option<String> {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().map(str::to_owned)
}

fn read_item(index: usize, item: DroppedItem) -> Result<Item, ApiError> {
    if let Some(path) = &item.path {
        let there = PathBuf::from(path);
        if there.is_absolute() && std::fs::symlink_metadata(&there).is_ok() {
            names::check_typed(path).map_err(bad)?;
            return Ok(Item::Here(there));
        }
    }
    let name = item
        .name
        .clone()
        .or_else(|| item.path.as_deref().and_then(last_part))
        .filter(|name| !name.is_empty())
        .ok_or_else(|| bad(format!("items[{index}] has no name")))?;
    names::check_item(&name).map_err(bad)?;
    let size = item
        .size
        .ok_or_else(|| bad(format!("items[{index}] ({name:?}) has no size")))?;
    Ok(Item::Wanted(Wanted {
        index,
        name,
        size,
        kind: item.kind,
    }))
}

fn check_kept(wanted: &[Wanted], limits: &TransferLimits) -> Result<(), ApiError> {
    for item in wanted {
        if item.kind == DroppedKind::File && item.size > limits.file {
            return Err(too_large(format!(
                "{:?} has {} bytes, and a file may have at most {} when the terminal is not at the prompt of a shell",
                item.name, item.size, limits.file
            )));
        }
    }
    let size = total(wanted);
    if size > limits.batch {
        return Err(too_large(format!(
            "the items take {size} bytes together, and at most {} fit when the terminal is not at the prompt of a shell",
            limits.batch
        )));
    }
    Ok(())
}

fn held_for(slots: &[Slot], wanted: &[Wanted], folder: &Path) -> usize {
    let paths = slots.iter().map(|slot| match slot {
        Slot::Here(path) => path.as_os_str().len(),
        _ => 0,
    });
    let folder = folder.as_os_str().len();
    let names = wanted.iter().map(|item| folder + item.name.len());
    COPIES_OF_A_PATH * paths.chain(names).sum::<usize>() + slots.len() * KEPT_BESIDE_A_NAME
}

fn total(wanted: &[Wanted]) -> u64 {
    wanted
        .iter()
        .fold(0, |size, item| size.saturating_add(item.size))
}

pub(crate) fn drop_items(
    host: &Arc<SessionHost>,
    asker: Asker,
    target: Target,
    items: Vec<DroppedItem>,
) -> Result<Dropped, ApiError> {
    if items.is_empty() {
        return Err(bad("items must hold a file or a folder"));
    }
    let transfers = host.transfers();
    let limits = transfers.limits();
    let mut slots = Vec::with_capacity(items.len());
    let mut wanted = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        slots.push(match read_item(index, item)? {
            Item::Here(path) => Slot::Here(path),
            Item::Wanted(item) => {
                wanted.push(item);
                Slot::Expected
            }
        });
    }
    if wanted.len() > MOST_ITEMS_DROPPED {
        return Err(bad(format!(
            "at most {MOST_ITEMS_DROPPED} files and folders can be copied at a time"
        )));
    }
    if wanted.is_empty() {
        let paths: Vec<PathBuf> = slots
            .into_iter()
            .filter_map(|slot| match slot {
                Slot::Here(path) => Some(path),
                _ => None,
            })
            .collect();
        paste(host, &asker, &target, &paths, None)?;
        return Ok(Dropped::default());
    }
    let size = total(&wanted);
    let shown = Shown::read_once_settled(host, &target.session, Some(target.generation))
        .map_err(host_failed)?;
    let place = match shown.prompt_folder(host, &target.session) {
        Some(folder) => Place::Shell(folder),
        None => {
            check_kept(&wanted, &limits)?;
            let place = kept_place(host, &target.session)?;
            let quoting = shown.quoting();
            for item in &wanted {
                let path = paneflow_files::shown(&place.folder().join(&item.name));
                quoting.word(&path).map_err(bad)?;
            }
            place
        }
    };
    check_place(&place, size, &limits).map_err(refused)?;
    let share = share_for(transfers, held_for(&slots, &wanted, place.folder()))?;
    let into = Destination::find(place.folder(), true, 1).map_err(refused)?;
    if matches!(place, Place::Shell(_)) {
        let probe = into.named("copy").map_err(refused)?;
        drop(Staged::beside(probe, Some(&transfers.journal), Arc::clone(&share)).map_err(refused)?);
    }
    let key = BatchKey {
        client: asker.client_id.clone(),
        id: uuid::Uuid::new_v4().to_string(),
    };
    let until = Instant::now() + limits.waits;
    let mut table = transfers.table();
    let mut send = Vec::with_capacity(wanted.len());
    for item in wanted {
        let reference = format!("{DROP}{}", uuid::Uuid::new_v4());
        send.push(ItemToSend {
            item: u32::try_from(item.index).unwrap_or(u32::MAX),
            reference: reference.clone(),
        });
        table.waiting.insert(
            reference,
            Waiting {
                client: key.client.clone(),
                session: target.session.clone(),
                surface: target.surface,
                until,
                expected: Expected::Item {
                    batch: key.clone(),
                    index: item.index,
                    name: item.name,
                    size: item.size,
                    kind: item.kind,
                },
            },
        );
    }
    table.batches.insert(
        key,
        Batch {
            asker,
            target,
            slots,
            into: Some(Arc::new(into)),
            place,
            share,
            size,
            running: Vec::new(),
            until,
        },
    );
    Transfers::watch(host, &mut table);
    Ok(Dropped { send })
}

fn paste(
    host: &SessionHost,
    asker: &Asker,
    target: &Target,
    paths: &[PathBuf],
    beside: Option<&Path>,
) -> Result<(), ApiError> {
    let shown = Shown::read_once_settled(host, &target.session, Some(target.generation))
        .map_err(host_failed)?;
    let quoting = shown.quoting();
    let words: Vec<String> = paths
        .iter()
        .map(|path| match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) if beside == Some(folder) => {
                quoting.beside_the_shell(&name.to_string_lossy())
            }
            _ => paneflow_files::shown(path),
        })
        .collect();
    for word in &words {
        names::check_typed(word).map_err(bad)?;
    }
    let text = quoting.paste(&words).map_err(bad)?;
    let written = host
        .input_parts(
            WriteTarget {
                session: &target.session,
                generation: Some(target.generation),
                remote_generation: None,
            },
            vec![Part::Paste(text)],
            asker.origin,
        )
        .map_err(host_failed)?;
    if asker.origin == InputOrigin::Program {
        log::info!(
            "paneflow-host: {}",
            crate::control::control_input_audit(&asker.name, &target.session, written as u64)
        );
    }
    Ok(())
}

fn finish(host: &SessionHost, batch: Batch) -> Result<(), Ended> {
    let transfers = host.transfers();
    let Batch {
        asker,
        target,
        place,
        slots,
        size,
        into: _held,
        ..
    } = batch;
    let mut paths = Vec::with_capacity(slots.len());
    let mut placed = Vec::new();
    let mut failed = None;
    for slot in slots {
        match slot {
            Slot::Here(path) => paths.push(path),
            Slot::Staged(parked) => match parked.place_under_a_free_name() {
                Ok(copy) => {
                    paths.push(copy.path());
                    placed.push(copy);
                }
                Err(problem) => {
                    failed = Some(Ended::from(problem));
                    break;
                }
            },
            Slot::Expected => {
                failed = Some(Ended::new(EndCode::Internal, "a file never arrived"));
                break;
            }
        }
    }
    let pasted = failed.map_or_else(
        || {
            let beside = match &place {
                Place::Shell(folder) => {
                    Shown::read_once_settled(host, &target.session, Some(target.generation))
                        .ok()
                        .and_then(|shown| shown.prompt_folder(host, &target.session))
                        .filter(|now| shell::is_the_same_folder(now, folder))
                        .and_then(|_| placed.first()?.path().parent().map(Path::to_path_buf))
                }
                Place::Kept(_) => None,
            };
            paste(host, &asker, &target, &paths, beside.as_deref()).map_err(|error| {
                let code = match error.code {
                    ErrorCode::BadRequest => EndCode::Policy,
                    ErrorCode::Internal => EndCode::Internal,
                    _ => EndCode::SurfaceClosed,
                };
                Ended::new(code, error.message)
            })
        },
        Err,
    );
    if let Err(ended) = pasted {
        for copy in placed.into_iter().rev() {
            let at = copy.path();
            if let Err(problem) = copy.undo() {
                log::warn!(
                    "paneflow-host: a copy that was not pasted stays at {}: {problem}",
                    at.display()
                );
            }
        }
        return Err(ended);
    }
    if let Place::Kept(folder) = place {
        folder.keep();
        let kept = Arc::clone(
            transfers
                .table()
                .kept
                .entry(target.session.clone())
                .or_default(),
        );
        kept.add(
            folder.folder().path().to_path_buf(),
            size,
            transfers.limits().kept,
            &transfers.budget,
        );
    }
    Ok(())
}
