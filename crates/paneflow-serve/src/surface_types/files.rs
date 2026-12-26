mod browser;

use std::collections::HashMap;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::methods::files::{
    CreateFileParams, DOWNLOAD, DownloadBeginParams, DownloadBegun, FILES_SURFACE, FileEntry,
    FileKind, FileListing, FilePath, FilesOptions, ListParams, NewKind, RenameParams, TrashParams,
    UPLOAD, UploadBeginParams, UploadBegun, methods, options_schema,
};
use paneflow_api::methods::surface_type::{SurfaceApi, SurfaceType, SurfaceVariant};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_files::{
    Budget, Counted, Destination, Listed, ListedKind, New, Plan, Problem, ROOM_LEFT_FREE, Reason,
    Refusal, Share, Staged, SystemTrash, Totals, Trash,
};
use paneflow_host::protocol::{ERR_BUSY, ERR_FRAME_TOO_LARGE, ERR_IN_USE};
use paneflow_host::worker_lane::ERR_NOT_FOUND;
use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream, EndCode};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{RunningSurface, Starting, SurfaceDriver, SurfaceStream};
use crate::registry::ServeError;
use crate::server::to_value;

const REF_LASTS: Duration = Duration::from_secs(60);
const DEADLINE: Duration = Duration::from_secs(60);
const PLAN_DEADLINE: Duration = Duration::from_secs(50);
const WAITING_AT_ONCE: usize = 16;
const STOP_WAIT: Duration = Duration::from_millis(1500);
const PAGE: u32 = 500;
const LARGEST_PAGE: usize = 512 * 1024;
const BUFFER: usize = 16 * 1024;
const JOURNAL: &str = "file-copies";

pub struct Files {
    journal: PathBuf,
    trash: Arc<dyn Trash>,
    left_free: u64,
    counts_for: Duration,
    budget: Arc<Budget>,
}

impl Files {
    pub fn new(home: &Path) -> Self {
        let journal = home.join(JOURNAL);
        let budget = Arc::<Budget>::default();
        let left = paneflow_files::left_behind(&journal);
        if !left.is_empty() {
            let counted_in = Arc::clone(&budget);
            let spawned = std::thread::Builder::new()
                .name("paneflow-serve-files-sweep".into())
                .spawn(move || paneflow_files::sweep(left, &counted_in));
            if let Err(error) = spawned {
                log::warn!("paneflow-serve: interrupted copies are not cleaned up: {error}");
            }
        }
        Self {
            journal,
            trash: Arc::new(SystemTrash),
            left_free: ROOM_LEFT_FREE,
            counts_for: PLAN_DEADLINE,
            budget,
        }
    }

    #[must_use]
    pub fn with_trash(self, trash: Arc<dyn Trash>) -> Self {
        Self { trash, ..self }
    }

    #[must_use]
    pub fn leaving_free(self, left_free: u64) -> Self {
        Self { left_free, ..self }
    }

    #[must_use]
    pub fn sharing(self, budget: Arc<Budget>) -> Self {
        Self { budget, ..self }
    }

    #[must_use]
    pub fn counting_for(self, counts_for: Duration) -> Self {
        Self { counts_for, ..self }
    }
}

impl SurfaceDriver for Files {
    fn describe(&self) -> SurfaceType {
        let mut methods = methods();
        methods.extend(browser::methods());
        SurfaceType {
            name: FILES_SURFACE.into(),
            title: "Files".into(),
            description: "Copies files to and from the server's machine, and lists, renames, creates and trashes them.".into(),
            process: false,
            sandbox: false,
            features: Vec::new(),
            variants: vec![SurfaceVariant {
                name: "service".into(),
                variant: format!("{FILES_SURFACE}.service"),
                title: "File service".into(),
                description: "Has no interface of its own: create it detached and call its methods.".into(),
                options_schema: Some(options_schema()),
                ..SurfaceVariant::default()
            }, browser::variant()],
            api: SurfaceApi {
                methods,
                ..SurfaceApi::default()
            },
            ..SurfaceType::default()
        }
    }

    fn define(
        &self,
        variant: &SurfaceVariant,
        options: Map<String, Value>,
    ) -> Result<SurfaceDefinition, ServeError> {
        let FilesOptions { cwd } = read(options)?;
        let home = home_folder()?;
        let folder = paneflow_files::resolve(&home, &home, cwd.as_deref().unwrap_or_default())
            .map_err(refused)?;
        let folder = if variant.ui.is_empty() {
            paneflow_files::folder_named(&folder).map_err(refused)?
        } else {
            folder
        };
        Ok(SurfaceDefinition {
            surface_type: Some(FILES_SURFACE.into()),
            variant: Some(variant.name.clone()),
            cwd: Some(paneflow_files::shown(&folder)),
            ui: variant.ui.clone(),
            ..SurfaceDefinition::default()
        })
    }

    fn deadline(&self) -> Duration {
        DEADLINE
    }

    fn answers_a_sandboxed_pane(&self) -> bool {
        false
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        let home = home_folder()?;
        let files = Service {
            cwd: starting
                .definition
                .cwd
                .as_ref()
                .map_or_else(|| home.clone(), PathBuf::from),
            home,
            journal: self.journal.clone(),
            trash: Arc::clone(&self.trash),
            left_free: self.left_free,
            counts_for: self.counts_for,
            budget: Arc::clone(&self.budget),
            transfers: Arc::default(),
        };
        if starting.definition.variant.as_deref() == Some("browser") {
            return browser::Browser::start(files, starting)
                .map(|browser| Arc::new(browser) as Arc<dyn RunningSurface>);
        }
        Ok(Arc::new(files))
    }
}

fn home_folder() -> Result<PathBuf, ServeError> {
    std::env::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or_else(|| ServeError::internal("the server's account has no home folder"))
}

fn read<T: DeserializeOwned>(args: Map<String, Value>) -> Result<T, ServeError> {
    serde_json::from_value(Value::Object(args))
        .map_err(|error| ServeError::invalid_params(error.to_string()))
}

fn refused(problem: Problem) -> ServeError {
    let data = Some(json!({"reason": problem.reason}));
    let of = match problem.reason {
        Reason::NotFound => ServeError {
            code: ERR_NOT_FOUND,
            message: problem.message,
            data: None,
        },
        Reason::Exists => ServeError {
            code: ERR_IN_USE,
            message: problem.message,
            data: None,
        },
        Reason::NoSpace => ServeError {
            code: ERR_FRAME_TOO_LARGE,
            message: problem.message,
            data: None,
        },
        Reason::Busy => ServeError {
            code: ERR_BUSY,
            message: problem.message,
            data: None,
        },
        Reason::Failed => ServeError::internal(problem.message),
        _ => ServeError::invalid_params(problem.message),
    };
    ServeError { data, ..of }
}

enum Transfer {
    Upload {
        share: Share,
        destination: Destination,
        announced: Totals,
        replace: bool,
    },
    Download(Plan),
    Drop(browser::IncomingDrop),
}

struct Waiting {
    until: Instant,
    transfer: Transfer,
}

#[derive(Default)]
struct Table {
    waiting: HashMap<String, Waiting>,
    running: usize,
    expiring: bool,
    stopped: bool,
}

#[derive(Default)]
struct Transfers {
    table: Mutex<Table>,
    fewer: Condvar,
}

struct RunningTransfer<'a>(&'a Transfers);

impl Drop for RunningTransfer<'_> {
    fn drop(&mut self) {
        self.0.table().running -= 1;
        self.0.fewer.notify_all();
    }
}

fn is_a_ref(reference: &str, kind: &str) -> bool {
    reference.strip_prefix(kind).is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(at, byte)| match at {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
            })
    })
}

impl Transfers {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self, reference: &str, kind: &str) -> Result<(), ServeError> {
        if !is_a_ref(reference, kind) {
            return Err(ServeError::invalid_params(format!(
                "ref must be {kind} followed by a UUID in lowercase"
            )));
        }
        let mut table = self.table();
        table
            .waiting
            .retain(|_, waiting| waiting.until > Instant::now());
        if table.waiting.contains_key(reference) {
            return Err(ServeError {
                code: ERR_IN_USE,
                message: format!("{reference} already waits for its stream"),
                data: None,
            });
        }
        if table
            .waiting
            .values()
            .filter(|waiting| !matches!(waiting.transfer, Transfer::Drop(_)))
            .count()
            >= WAITING_AT_ONCE
        {
            return Err(ServeError {
                code: ERR_BUSY,
                message: format!(
                    "{WAITING_AT_ONCE} copies already wait for their stream; open one of them first"
                ),
                data: None,
            });
        }
        Ok(())
    }

    fn wait(
        self: &Arc<Self>,
        reference: String,
        kind: &str,
        transfer: Transfer,
    ) -> Result<u64, ServeError> {
        self.check(&reference, kind)?;
        let mut table = self.table();
        if table.stopped {
            return Err(ServeError::internal("the surface is closing"));
        }
        table.waiting.insert(
            reference,
            Waiting {
                until: Instant::now() + REF_LASTS,
                transfer,
            },
        );
        self.start_expiry(&mut table);
        Ok(u64::try_from(REF_LASTS.as_millis()).unwrap_or(u64::MAX))
    }

    fn start_expiry(self: &Arc<Self>, table: &mut Table) {
        if !table.expiring {
            let transfers = Arc::clone(self);
            table.expiring = std::thread::Builder::new()
                .name("paneflow-serve-files-expiry".into())
                .spawn(move || transfers.expire())
                .is_ok();
        }
    }

    fn expire(&self) {
        let mut table = self.table();
        loop {
            let now = Instant::now();
            table.waiting.retain(|_, waiting| waiting.until > now);
            let Some(next) = table.waiting.values().map(|waiting| waiting.until).min() else {
                table.expiring = false;
                return;
            };
            table = self
                .fewer
                .wait_timeout(table, next.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn take(&self, reference: &str) -> Option<(Transfer, RunningTransfer<'_>)> {
        let mut table = self.table();
        if table.stopped {
            return None;
        }
        let waiting = table.waiting.remove(reference)?;
        self.fewer.notify_all();
        if waiting.until <= Instant::now() {
            return None;
        }
        table.running += 1;
        Some((waiting.transfer, RunningTransfer(self)))
    }

    fn stop(&self) {
        let mut table = self.table();
        table.stopped = true;
        table.waiting.clear();
        self.fewer.notify_all();
        let _ = self
            .fewer
            .wait_timeout_while(table, STOP_WAIT, |table| table.running > 0);
    }
}

#[derive(Clone)]
struct Service {
    cwd: PathBuf,
    home: PathBuf,
    journal: PathBuf,
    trash: Arc<dyn Trash>,
    left_free: u64,
    counts_for: Duration,
    budget: Arc<Budget>,
    transfers: Arc<Transfers>,
}

fn told(path: &Path) -> FilePath {
    FilePath {
        path: paneflow_files::shown(path),
    }
}

fn entry(listed: Listed) -> FileEntry {
    let seconds = listed
        .modified
        .and_then(paneflow_files::Stamp::time)
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    FileEntry {
        name: listed.name,
        name_is_exact: listed.name_is_exact,
        kind: match listed.kind {
            ListedKind::File => FileKind::File,
            ListedKind::Folder => FileKind::Folder,
            ListedKind::Link => FileKind::Link,
            ListedKind::Other => FileKind::Other,
        },
        size: listed.size,
        modified: seconds.map(|since| paneflow_api::time::rfc3339(since.as_secs())),
        target: listed.target,
        leads_to_a_folder: listed.leads_to_a_folder,
        hidden: listed.hidden,
        read_only: listed.read_only,
        mode: listed.mode.map(|mode| format!("{mode:04o}")),
    }
}

impl Service {
    fn resolve(&self, given: &str) -> Result<PathBuf, ServeError> {
        paneflow_files::resolve(&self.cwd, &self.home, given).map_err(refused)
    }

    fn named(&self, given: &str) -> Result<PathBuf, ServeError> {
        if given.is_empty() {
            return Err(ServeError::invalid_params("path must not be empty"));
        }
        self.resolve(given)
    }

    fn upload_begin(&self, params: UploadBeginParams) -> Result<UploadBegun, ServeError> {
        self.transfers.check(&params.reference, UPLOAD)?;
        let announced = Totals {
            roots: params.roots,
            entries: params.entries,
            size: params.size,
        };
        if announced.roots == 0
            || announced.entries < announced.roots
            || announced.entries > paneflow_files::MOST_ENTRIES
        {
            return Err(ServeError::invalid_params(format!(
                "a copy holds at least one root, and from as many entries as roots to {}",
                paneflow_files::MOST_ENTRIES
            )));
        }
        let destination = Destination::find(
            &self.resolve(&params.path)?,
            paneflow_files::asks_for_a_folder(&params.path),
            announced.roots,
        )
        .map_err(refused)?;
        destination
            .check(announced.size, self.left_free, params.replace)
            .map_err(refused)?;
        let path = paneflow_files::shown(&destination.path());
        let share = self
            .budget
            .share()
            .map_err(|refused| self::refused(refused.into()))?;
        let transfer = Transfer::Upload {
            share,
            destination,
            announced,
            replace: params.replace,
        };
        Ok(UploadBegun {
            path,
            expires_in_ms: self.transfers.wait(params.reference, UPLOAD, transfer)?,
        })
    }

    fn download_begin(&self, params: DownloadBeginParams) -> Result<DownloadBegun, ServeError> {
        self.transfers.check(&params.reference, DOWNLOAD)?;
        if params.paths.is_empty() {
            return Err(ServeError::invalid_params("paths must name something"));
        }
        let until = Instant::now() + self.counts_for;
        let goes_on = || Instant::now() < until && !self.transfers.table().stopped;
        let share = self
            .budget
            .share()
            .map_err(|refused| self::refused(refused.into()))?;
        let mut sources = Counted::new(&share);
        for given in &params.paths {
            let source = self.named(given)?;
            let found = paneflow_files::expand(&source, &share, &goes_on).map_err(refused)?;
            sources.append(found).map_err(|full| refused(full.into()))?;
        }
        let plan = Plan::new(&sources, params.recursive, share, &goes_on).map_err(refused)?;
        drop(sources);
        self.wait_for_download(params.reference, plan)
    }

    fn download_entry(
        &self,
        path: PathBuf,
        reference: String,
    ) -> Result<DownloadBegun, ServeError> {
        let _local = paneflow_git::shares::refuse_indirect_shares(&path)
            .map_err(ServeError::invalid_params)?;
        let until = Instant::now() + self.counts_for;
        let share = self.budget.share().map_err(|error| refused(error.into()))?;
        let plan = Plan::new(&[path], true, share, &|| {
            Instant::now() < until && !self.transfers.table().stopped
        })
        .map_err(refused)?;
        self.wait_for_download(reference, plan)
    }

    fn wait_for_download(
        &self,
        reference: String,
        plan: Plan,
    ) -> Result<DownloadBegun, ServeError> {
        let Totals {
            roots,
            entries,
            size,
        } = plan.totals();
        Ok(DownloadBegun {
            roots,
            entries,
            size,
            expires_in_ms: self
                .transfers
                .wait(reference, DOWNLOAD, Transfer::Download(plan))?,
        })
    }

    fn list(&self, params: &ListParams) -> Result<FileListing, ServeError> {
        let folder = self.resolve(params.path.as_deref().unwrap_or_default())?;
        let most = usize::try_from(params.limit.unwrap_or(PAGE)).unwrap_or(usize::MAX);
        let listing = paneflow_files::list(&folder, params.after.as_deref(), most, LARGEST_PAGE)
            .map_err(refused)?;
        Ok(FileListing {
            path: paneflow_files::shown(&folder),
            entries: listing.entries.into_iter().map(entry).collect(),
            total: listing.total as u64,
            next: listing.next,
        })
    }

    fn receive(
        &self,
        bytes: &ByteStream,
        share: &Arc<Share>,
        destination: Destination,
        announced: Totals,
        replace: bool,
    ) -> EndCode {
        let at = paneflow_files::shown(&destination.path());
        let staged = match Staged::beside(destination, Some(&self.journal), Arc::clone(share)) {
            Ok(staged) => staged,
            Err(problem) => {
                log::warn!("paneflow-serve: a copy to {at} cannot start: {problem}");
                return match problem.reason {
                    Reason::NoSpace => EndCode::ResourceExhausted,
                    _ => EndCode::Internal,
                };
            }
        };
        let received = match staged.receive(bytes, announced, self.left_free) {
            Ok(received) => received,
            Err(refusal) => {
                log::warn!("paneflow-serve: nothing was copied to {at}: {refusal}");
                return match refusal {
                    Refusal::Broken(_) => EndCode::Policy,
                    Refusal::NoSpace(_) | Refusal::NoMemory(_) => EndCode::ResourceExhausted,
                    Refusal::Cut(_) => EndCode::Aborted,
                    Refusal::Failed(_) => EndCode::Internal,
                };
            }
        };
        if let Some(ended) = bytes.ended() {
            return ended;
        }
        let answer = received
            .place(replace)
            .map_err(std::io::Error::other)
            .and_then(|report| {
                let mut out = BufWriter::with_capacity(BUFFER, bytes);
                serde_json::to_writer(&mut out, &report)?;
                out.flush()
            });
        match answer {
            Ok(()) => EndCode::Ok,
            Err(error) => {
                log::warn!("paneflow-serve: the report of a copy to {at} is lost: {error}");
                EndCode::Internal
            }
        }
    }
}

fn send(bytes: &ByteStream, plan: &Plan) -> EndCode {
    match plan.pack(BufWriter::with_capacity(BUFFER, bytes)) {
        Ok(_) => EndCode::Ok,
        Err(error) => {
            log::info!("paneflow-serve: a copy from this machine was cut: {error}");
            EndCode::Aborted
        }
    }
}

impl RunningSurface for Service {
    fn call(&self, method: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        match method {
            "upload_begin" => to_value(self.upload_begin(read(args)?)?),
            "download_begin" => to_value(self.download_begin(read(args)?)?),
            "list" => to_value(self.list(&read(args)?)?),
            "rename" => {
                let RenameParams { path, name } = read(args)?;
                let renamed = paneflow_files::rename(&self.named(&path)?, &name);
                to_value(told(&renamed.map_err(refused)?))
            }
            "create" => {
                let CreateFileParams { path, kind } = read(args)?;
                let path = self.named(&path)?;
                let new = match kind {
                    NewKind::File => New::File,
                    NewKind::Folder => New::Folder,
                };
                paneflow_files::create(&path, new).map_err(refused)?;
                to_value(told(&path))
            }
            "trash" => {
                let TrashParams { path } = read(args)?;
                let path = self.named(&path)?;
                self.trash.take(&path).map_err(refused)?;
                to_value(told(&path))
            }
            _ => Err(ServeError::method_not_found(method)),
        }
    }

    fn stream(&self, stream: SurfaceStream) {
        let bytes = stream.bytes;
        if stream.subprotocol != BYTES_SUBPROTOCOL {
            return bytes.end(EndCode::SubprotocolNotSupported);
        }
        let Some((transfer, _running)) = self.transfers.take(&stream.reference) else {
            return bytes.end(EndCode::RefNotFound);
        };
        let code = match transfer {
            Transfer::Upload {
                share,
                destination,
                announced,
                replace,
            } => self.receive(&bytes, &Arc::new(share), destination, announced, replace),
            Transfer::Download(plan) => send(&bytes, &plan),
            Transfer::Drop(drop) => self.receive_drop(&bytes, drop),
        };
        bytes.end(code);
    }

    fn stop(&self) {
        self.transfers.stop();
    }
}
