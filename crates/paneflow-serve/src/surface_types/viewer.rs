mod keeping;
mod preview;
mod unsaved;

pub(super) use preview::binary;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paneflow_api::methods::surface_type::{
    INLINE_DATA, OpenFormat, OpenRank, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_api::methods::terminal_files::{Dropped, ItemToSend};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_files::{
    Budget, Destination, ROOM_LEFT_FREE, RetainedFile, RetainedFolder, Staged, Totals,
};
use paneflow_home::held::{Folder, cause};
use paneflow_host::drawn::{Screen, ScreenEvent, ScreenHandle, ScreenSize, Waited};
use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream, EndCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use self::keeping::{Keeper, Keeping, Missing, Prepared, Sealed};
use self::unsaved::{Checks, Left, Note, Unsaved};
use super::{
    LeftOut, RunningSurface, Starting, SurfaceCaller, SurfaceDriver, SurfaceHandle, SurfaceStream,
};
use crate::registry::ServeError;
use crate::surface_states::NotSaved;

const STATE: &str = "viewer.json";
const UPLOAD: &str = "content";
const OPEN_TAKES_NO_DATA: &str = "open takes no data, only paths; call drop with one item instead, \
    with its data as base64 up to 64 KiB, or without data to get a reference to stream it to";
const DROPPED_TEXT: &str = "Dropped text";
const MAX_SAVED: u64 = 4 * 1024 * 1024;
const MAX_DROP: u64 = 100_000_000;
const MAX_STORED: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ITEMS: usize = 4_096;
const PENDING_FOR: Duration = Duration::from_secs(60);
const REFRESH: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(crate) struct Viewer {
    home: Option<PathBuf>,
    budget: Arc<Budget>,
    stored: Arc<AtomicU64>,
    unsaved: Option<Arc<Unsaved>>,
}

impl Viewer {
    pub(crate) fn hosted(home: &Path, budget: Arc<Budget>) -> Self {
        let home = home.join("viewer-drops");
        let (unsaved, interrupted) = Unsaved::open(&home);
        if !interrupted.is_empty() {
            let budget = Arc::clone(&budget);
            if let Err(error) = std::thread::Builder::new()
                .name("paneflow-viewer-sweep".into())
                .spawn(move || paneflow_files::sweep(interrupted, &budget))
            {
                log::warn!("paneflow-serve: interrupted viewer drops are not cleaned up: {error}");
            }
        }
        Self {
            home: Some(home),
            budget,
            stored: Arc::default(),
            unsaved: Some(Arc::new(unsaved)),
        }
    }
}

fn items_schema(open: bool) -> Value {
    let mut properties = json!({
        "items": {
            "type": "array", "minItems": 1, "maxItems": MAX_ITEMS,
            "items": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string"},
                    "name": {"type": "string"},
                    "path": {"type": "string"},
                    "mime": {"type": "string"},
                    "size": {"type": "integer", "minimum": 0}
                },
                "additionalProperties": false
            }
        }
    });
    if open {
        properties["index"] = json!({"type": "integer", "minimum": 0});
    } else {
        properties["items"]["items"]["properties"]["data"] =
            json!({"type": "string", "description": INLINE_DATA});
    }
    json!({"type": "object", "required": ["items"], "properties": properties, "additionalProperties": false})
}

impl SurfaceDriver for Viewer {
    fn check_call(&self, method: &str, args: &Map<String, Value>) -> Result<(), ServeError> {
        let mut items = args
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        if method == "open" && items.any(|item| item.get("data").is_some()) {
            return Err(show_error(OPEN_TAKES_NO_DATA));
        }
        Ok(())
    }

    fn describe(&self) -> SurfaceType {
        let method = |description: &str, open| SurfaceMethod {
            description: description.into(),
            input_schema: items_schema(open),
            output_schema: json!({"type": "object"}),
            actions: Vec::new(),
        };
        SurfaceType {
            name: "viewer".into(),
            title: "Viewer".into(),
            description: "Views files and folders on the server.".into(),
            variants: vec![SurfaceVariant {
                name: "file".into(),
                variant: "viewer.file".into(),
                title: "File Viewer".into(),
                description: "Reads files in a terminal and moves between the open items.".into(),
                options_schema: Some(json!({
                    "type": "object",
                    "properties": {"path": {"type": "string", "description": "Absolute path of the first file or folder"}},
                    "additionalProperties": false
                })),
                ui: vec!["terminal".into()],
                drop: vec!["file".into(), "directory".into(), "text/plain".into()],
                open: vec![OpenFormat {
                    types: vec!["*/*".into()],
                    rank: OpenRank::Fallback,
                    many: true,
                }],
                ..SurfaceVariant::default()
            }],
            api: SurfaceApi {
                methods: BTreeMap::from([
                    (
                        "open".into(),
                        method("Replace the items in the viewer.", true),
                    ),
                    (
                        "drop".into(),
                        method("Replace the view with the first dropped item.", false),
                    ),
                ]),
                ..SurfaceApi::default()
            },
            ..SurfaceType::default()
        }
    }

    fn define(
        &self,
        variant: &SurfaceVariant,
        mut options: Map<String, Value>,
    ) -> Result<SurfaceDefinition, ServeError> {
        let path = options
            .remove("path")
            .and_then(|path| path.as_str().map(str::to_owned));
        if let Some(path) = &path {
            check_path(Path::new(path), None)?;
        }
        Ok(SurfaceDefinition {
            surface_type: Some("viewer".into()),
            variant: Some(variant.name.clone()),
            ui: variant.ui.clone(),
            path,
            ..SurfaceDefinition::default()
        })
    }

    fn answers_a_sandboxed_pane(&self) -> bool {
        false
    }

    fn keep_only(&self, held: &dyn Fn() -> HashSet<u64>) {
        if let Some(unsaved) = &self.unsaved {
            unsaved.keep_only(held);
        }
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        Ok(running(
            starting,
            self.home.clone(),
            Arc::clone(&self.budget),
            Arc::clone(&self.stored),
            self.unsaved.clone(),
        )?)
    }
}

pub(super) fn markdown(starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
    Ok(running(
        starting,
        None,
        Arc::default(),
        Arc::default(),
        None,
    )?)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
struct Item {
    kind: Option<String>,
    name: Option<String>,
    path: Option<PathBuf>,
    mime: Option<String>,
    data: Option<String>,
    size: Option<u64>,
}

impl Item {
    fn title(&self) -> &str {
        self.name
            .as_deref()
            .or_else(|| self.path.as_deref()?.file_name()?.to_str())
            .unwrap_or(if self.data.is_some() {
                DROPPED_TEXT
            } else {
                "Untitled item"
            })
    }

    fn can_be_opened(&self) -> bool {
        matches!(self.kind.as_deref(), None | Some("file" | "directory"))
    }

    fn was_dropped_as_text(&self) -> bool {
        matches!(self.kind.as_deref(), Some("data" | "text"))
    }

    fn is_a_folder(&self) -> bool {
        self.kind.as_deref() == Some("directory")
    }

    fn dropped(mut self) -> Self {
        let known = self.can_be_opened();
        self.mime = None;
        if self.path.is_some() {
            self.data = None;
            self.kind = self.kind.filter(|_| known);
        } else if !known {
            self.kind = Some("data".into());
            self.name.get_or_insert_with(|| DROPPED_TEXT.into());
            if self.size == Some(0) {
                self.data.get_or_insert_default();
            }
        }
        self
    }

    fn check(&self) -> Result<(), ServeError> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| ServeError::invalid_params("The selected item has no path."))?;
        check_path(path, self.kind.as_deref())
    }
}

fn check_path(path: &Path, kind: Option<&str>) -> Result<(), ServeError> {
    if !path.is_absolute() {
        return Err(ServeError::invalid_params(
            "The item needs an absolute path.",
        ));
    }
    let _local =
        paneflow_git::shares::refuse_indirect_shares(path).map_err(ServeError::invalid_params)?;
    let info = std::fs::metadata(path).map_err(show_error)?;
    match (kind, info.is_dir(), info.is_file()) {
        (Some("directory") | None, true, _) => {
            std::fs::read_dir(path).map(drop).map_err(show_error)
        }
        (Some("file") | None, _, true) => preview::open(path).map(drop).map_err(show_error),
        _ => Err(ServeError::invalid_params(
            "The item is not a regular file or folder of the requested kind.",
        )),
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    items: Vec<Item>,
    index: usize,
    offset: u64,
    navigator: bool,
    received: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    received_folder_size: Option<u64>,
    #[serde(skip_serializing_if = "Missing::is_empty")]
    received_missing: Missing,
    #[serde(skip_serializing_if = "Missing::is_empty")]
    received_damaged: Missing,
    received_unchecked: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    received_from: Option<String>,
}

#[derive(Deserialize)]
struct Items {
    items: Vec<Item>,
    #[serde(default)]
    index: usize,
}

struct Received {
    content: ReceivedContent,
    space: Arc<Space>,
    arrived: u64,
    gone: Missing,
    keeping: Mutex<Keeping>,
    checks: Mutex<Checks>,
    is_synced: AtomicBool,
}

impl Received {
    fn of(content: ReceivedContent, space: Arc<Space>, arrived: u64) -> Self {
        Self {
            content,
            space,
            arrived,
            gone: Missing::default(),
            keeping: Mutex::default(),
            checks: Mutex::default(),
            is_synced: AtomicBool::new(false),
        }
    }

    fn what_the_checks_say(&self, title: &str) -> Option<String> {
        let checks = lock(&self.checks);
        if !matches!(self.content, ReceivedContent::Folder(_)) && !checks.damaged.is_empty() {
            return Some(format!(
                "The received {title:?} was damaged on the disk before it was saved."
            ));
        }
        (checks.uncheckable > 0).then(|| {
            format!(
                "Not checked for damage after the restart: {} received entries.",
                checks.uncheckable
            )
        })
    }
}

enum ReceivedContent {
    File {
        file: Mutex<File>,
        temporary: Option<RetainedFile>,
    },
    Folder(RetainedFolder),
    Inline(Vec<u8>),
    Gone,
}

struct Space {
    used: Arc<AtomicU64>,
    size: u64,
}

impl Space {
    fn take(used: &Arc<AtomicU64>, size: u64, replaced: u64) -> Result<Self, ServeError> {
        used.try_update(Ordering::Relaxed, Ordering::Relaxed, |total| {
            total
                .checked_add(size)
                .filter(|total| total.saturating_sub(replaced) <= MAX_STORED)
        })
        .map_err(|_| show_error("The viewers have no space left for another drop."))?;
        Ok(Self {
            used: Arc::clone(used),
            size,
        })
    }

    fn shorten(&mut self, size: u64) {
        self.used.fetch_sub(self.size - size, Ordering::Relaxed);
        self.size = size;
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        self.used.fetch_sub(self.size, Ordering::Relaxed);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Pending {
    reference: String,
    client: String,
    item: Item,
    expires: Instant,
    space: Arc<Space>,
    stream: Option<Arc<ByteStream>>,
}

struct View {
    saved: Saved,
    upload: Option<Arc<Received>>,
    pending: Option<Pending>,
    screen: Option<ScreenHandle>,
    revision: u64,
    notice: Option<String>,
    waiting: Option<String>,
    missing: Arc<Missing>,
}

impl View {
    fn space_to_give_back(&self) -> u64 {
        let shown = self.upload.as_ref().map_or(0, |upload| upload.space.size);
        let arriving = self
            .pending
            .as_ref()
            .map_or(0, |pending| pending.space.size);
        shown + arriving
    }

    fn cancel(&mut self, code: EndCode) {
        if let Some(stream) = self.pending.take().and_then(|pending| pending.stream) {
            stream.end(code);
        }
    }

    fn replace(&mut self, items: Vec<Item>, index: usize, upload: Option<Arc<Received>>) {
        self.cancel(EndCode::Aborted);
        self.saved.items = items;
        self.saved.index = index;
        self.saved.offset = 0;
        self.saved.received = upload.is_some();
        self.saved.received_folder_size = None;
        self.saved.received_missing = Missing::default();
        self.missing = Arc::default();
        self.upload = upload;
        self.notice = None;
        self.changed();
    }

    fn shows(&self, upload: &Arc<Received>) -> bool {
        self.upload
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, upload))
    }

    fn show_missing(&mut self, missing: Missing) {
        if *self.missing != missing {
            self.missing = Arc::new(missing);
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(screen) = &self.screen {
            screen.wake();
        }
    }
}

struct Running {
    view: Mutex<View>,
    handle: SurfaceHandle,
    home: Option<PathBuf>,
    budget: Arc<Budget>,
    stored: Arc<AtomicU64>,
    surface: u64,
    unsaved: Option<Arc<Unsaved>>,
    replaces_received: AtomicBool,
    prepared: Mutex<Option<(Option<Arc<Received>>, Prepared)>>,
}

fn running(
    starting: Starting,
    home: Option<PathBuf>,
    budget: Arc<Budget>,
    stored: Arc<AtomicU64>,
    unsaved: Option<Arc<Unsaved>>,
) -> Result<Arc<Running>, ServeError> {
    let surface = starting.surface;
    if let Some(unsaved) = unsaved.as_deref().filter(|_| !starting.handle.is_placed()) {
        unsaved.forget(surface);
    }
    let state = starting.saved.as_ref().map(read_state);
    let saved_whole = unsaved.as_deref().and_then(|unsaved| {
        let (Some(Ok(state)), Some(folder)) = (&state, &starting.saved) else {
            return None;
        };
        let note = unsaved.note(surface).ok().flatten()?;
        if state.received_from.as_ref() != Some(&note.id) || !state.received_missing.is_empty() {
            return None;
        }
        let received = read_received(state, folder, home.as_deref(), &budget, &stored).ok()?;
        unsaved.discard(surface);
        Some(received)
    });
    let left = match unsaved.as_deref() {
        Some(unsaved) if saved_whole.is_none() => unsaved.left(surface, &stored),
        _ => Left::Nothing,
    };
    let mut waiting = None;
    let left = match left {
        Left::Found(found) => Some(*found),
        Left::Nothing => None,
        Left::Gone(note) => {
            if let Some(unsaved) = &unsaved {
                unsaved.give_up(surface, &note);
                unsaved.delete(&note);
            }
            None
        }
        Left::Waiting(notice) => {
            waiting = Some(notice);
            None
        }
    };
    let replaces_received = match &state {
        Some(Ok(state)) => state.received && !state.received_missing.is_everything(),
        Some(Err(_)) => true,
        None => false,
    };
    let is_left = left.is_some();
    let (saved, upload) = match (left, starting.saved) {
        (Some((note, received)), folder) => {
            let state = state.and_then(Result::ok);
            let is_the_same = |state: &Saved| state.received_from.as_ref() == Some(&note.id);
            let (saved, keeping) = match (state, folder) {
                (Some(state), Some(folder)) if is_the_same(&state) => {
                    let keeping = keeping_of(&state, &folder);
                    (state, keeping)
                }
                (state, _) => {
                    let saved = Saved {
                        items: vec![note.item],
                        navigator: state.is_none_or(|state| state.navigator),
                        received: true,
                        ..Saved::default()
                    };
                    (saved, Keeping::default())
                }
            };
            let received = Received {
                keeping: Mutex::new(keeping),
                ..received
            };
            (saved, Some(received))
        }
        (None, Some(folder)) => {
            let saved = match state {
                Some(state) => state?,
                None => Saved::default(),
            };
            let upload = match saved_whole {
                Some(received) => Some(received),
                None if saved.received => Some(read_received(
                    &saved,
                    &folder,
                    home.as_deref(),
                    &budget,
                    &stored,
                )?),
                None => None,
            };
            (saved, upload)
        }
        (None, None) => {
            let items = starting
                .definition
                .path
                .map(|path| Item {
                    path: Some(PathBuf::from(path)),
                    ..Item::default()
                })
                .into_iter()
                .collect();
            let saved = Saved {
                items,
                navigator: true,
                ..Saved::default()
            };
            (saved, None)
        }
    };
    let missing = match &upload {
        Some(upload) if !is_left => upload.gone.clone(),
        _ => saved.received_missing.clone(),
    };
    if is_left || waiting.is_some() {
        starting.handle.changed();
    }
    Ok(Arc::new(Running {
        view: Mutex::new(View {
            missing: Arc::new(missing),
            saved,
            upload: upload.map(Arc::new),
            pending: None,
            screen: None,
            revision: 0,
            notice: unsaved
                .as_deref()
                .and_then(|unsaved| unsaved.tell_what_was_lost(surface)),
            waiting,
        }),
        handle: starting.handle,
        surface,
        home,
        budget,
        stored,
        unsaved,
        replaces_received: AtomicBool::new(replaces_received),
        prepared: Mutex::default(),
    }))
}

fn read_state(folder: &Folder) -> Result<Saved, ServeError> {
    let mut bytes = Vec::new();
    folder
        .file(OsStr::new(STATE))
        .map_err(|error| show_error(cause(&error)))?
        .take(MAX_SAVED + 1)
        .read_to_end(&mut bytes)
        .map_err(show_error)?;
    let saved: Saved = serde_json::from_slice(&bytes).map_err(show_error)?;
    if bytes.len() as u64 > MAX_SAVED
        || saved.items.len() > MAX_ITEMS
        || saved.index >= saved.items.len().max(1)
    {
        return Err(ServeError::invalid_params(
            "The viewer snapshot is out of bounds.",
        ));
    }
    Ok(saved)
}

fn keeping_of(saved: &Saved, folder: &Folder) -> Keeping {
    let missing = &saved.received_missing;
    if missing.is_everything() || missing.unnamed() > 0 {
        return Keeping::default();
    }
    folder
        .file(OsStr::new(UPLOAD))
        .and_then(|file| {
            let seal = Sealed::of(&file).read_all()?;
            let missing = missing.clone().read_back();
            Keeping::of_a_saved_copy(file, saved.received_folder_size, missing, seal)
        })
        .unwrap_or_default()
}

fn read_received(
    saved: &Saved,
    folder: &Folder,
    home: Option<&Path>,
    budget: &Arc<Budget>,
    stored: &Arc<AtomicU64>,
) -> Result<Received, ServeError> {
    let gone = saved.received_missing.clone();
    if gone.is_everything() {
        let space = Arc::new(Space::take(stored, 0, 0)?);
        return Ok(Received {
            gone,
            ..Received::of(ReceivedContent::Gone, space, 0)
        });
    }
    let checks = Mutex::new(Checks::done_before(
        saved.received_damaged.clone(),
        saved.received_unchecked,
    ));
    let title = saved.items.first().map(Item::title).unwrap_or_default();
    let unopened = |error: &dyn std::fmt::Display| {
        show_error(format!("The received {title:?} cannot be opened: {error}"))
    };
    let file = folder
        .file(OsStr::new(UPLOAD))
        .map_err(|error| unopened(cause(&error)))?;
    let size = if let Some(size) = saved.received_folder_size {
        size
    } else {
        file.metadata().map_err(|error| unopened(&error))?.len()
    };
    if size > MAX_DROP {
        return Err(show_error("The saved viewer content is too large."));
    }
    let space = Arc::new(Space::take(stored, size, 0)?);
    if saved.received_folder_size.is_none() {
        let content = ReceivedContent::File {
            file: Mutex::new(file),
            temporary: None,
        };
        return Ok(Received {
            gone,
            checks,
            ..Received::of(content, space, size)
        });
    }
    let home = home.ok_or_else(|| show_error("The viewer has no directory for streamed drops."))?;
    let mut archive = Sealed::of(&file);
    let received = receive_content(&mut archive, home, budget, space, Arriving::SavedFolder)
        .map_err(|error| unopened(&error.message))?;
    let seal = archive.read_all().map_err(|error| unopened(&error))?;
    let keeping = Keeping::of_a_saved_copy(file, Some(size), Missing::default(), seal)
        .map_err(|error| unopened(&error))?;
    Ok(Received {
        gone: if gone.is_empty() { received.gone } else { gone },
        keeping: Mutex::new(keeping),
        checks,
        ..received
    })
}

fn show_error(error: impl std::fmt::Display) -> ServeError {
    ServeError::invalid_params(error.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arriving {
    File,
    Folder,
    SavedFolder,
}

fn receive_content(
    input: impl Read,
    home: &Path,
    budget: &Arc<Budget>,
    space: Arc<Space>,
    arriving: Arriving,
) -> Result<Received, ServeError> {
    let folder = arriving != Arriving::File;
    paneflow_home::create_private_dir_all(home).map_err(show_error)?;
    let destination = Destination::find(home, true, 1).map_err(show_error)?;
    let size = space.size;
    destination
        .check(size, ROOM_LEFT_FREE, false)
        .map_err(show_error)?;
    let share = Arc::new(budget.share().map_err(show_error)?);
    let retained = Staged::beside(destination, Some(&home.join("journal")), share)
        .map_err(show_error)?
        .with_files_up_to(Some(MAX_DROP))
        .with_an_inventory()
        .receive(
            input,
            Totals {
                roots: 1,
                entries: if folder {
                    paneflow_files::MOST_ENTRIES
                } else {
                    1
                },
                size,
            },
            ROOM_LEFT_FREE,
        )
        .map_err(show_error)?;
    let mut gone = Missing::default();
    let (content, arrived) = if folder {
        let folder = if arriving == Arriving::SavedFolder {
            gone = Missing::told_by(retained.failures(), retained.failed());
            retained.retain_folder_without_what_was_told_failed()
        } else {
            retained.retain_only_folder()
        }
        .map_err(show_error)?;
        (ReceivedContent::Folder(folder), size)
    } else {
        let retained = retained.retain_only_file().map_err(show_error)?;
        let file = retained.file.try_clone().map_err(show_error)?;
        let arrived = file.metadata().map_err(show_error)?.len();
        if arrived > size {
            return Err(show_error("The dropped file exceeded its reserved size."));
        }
        let content = ReceivedContent::File {
            file: Mutex::new(file),
            temporary: Some(retained),
        };
        (content, arrived)
    };
    Ok(Received {
        gone,
        ..Received::of(content, space, arrived)
    })
}

impl RunningSurface for Running {
    fn call_with_caller(
        &self,
        method: &str,
        args: Map<String, Value>,
        caller: Option<SurfaceCaller>,
    ) -> Result<Value, ServeError> {
        let Items { mut items, index } =
            serde_json::from_value(Value::Object(args)).map_err(show_error)?;
        match method {
            "open" => {
                let selected = items
                    .get(index)
                    .ok_or_else(|| show_error("The item index is out of bounds."))?;
                if !selected.can_be_opened() {
                    return Ok(json!({"declined": true}));
                }
                selected.check()?;
                self.replace(&mut lock(&self.view), items, index, None);
                self.handle.changed();
                Ok(json!({}))
            }
            "drop" => {
                if items.is_empty() {
                    return Err(show_error("Drop at least one item."));
                }
                let mut item = items.swap_remove(0).dropped();
                if let Some(encoded) = item.data.take() {
                    item.name.get_or_insert_with(|| DROPPED_TEXT.into());
                    let content = STANDARD.decode(encoded).map_err(show_error)?;
                    self.show_inline(item, content)?;
                } else if item.path.is_some() {
                    item.check()?;
                    self.replace(&mut lock(&self.view), vec![item], 0, None);
                } else {
                    return self.await_drop(item, caller);
                }
                self.handle.changed();
                Ok(json!({}))
            }
            _ => Err(show_error("Unknown viewer method.")),
        }
    }

    fn stream(&self, stream: SurfaceStream) {
        if stream.subprotocol != BYTES_SUBPROTOCOL {
            stream.bytes.end(EndCode::SubprotocolNotSupported);
            return;
        }
        let bytes = Arc::new(stream.bytes);
        let (item, space) = {
            let mut view = lock(&self.view);
            let Some(pending) = view.pending.as_mut().filter(|pending| {
                pending.reference == stream.reference
                    && pending.client == stream.client_id
                    && pending.expires > Instant::now()
                    && pending.stream.is_none()
            }) else {
                bytes.end(EndCode::RefNotFound);
                return;
            };
            pending.stream = Some(Arc::clone(&bytes));
            (pending.item.clone(), Arc::clone(&pending.space))
        };
        let arriving = if item.is_a_folder() {
            Arriving::Folder
        } else {
            Arriving::File
        };
        let uploaded = self.receive(&bytes, space, arriving);
        let mut view = lock(&self.view);
        if !view
            .pending
            .as_ref()
            .is_some_and(|pending| pending.reference == stream.reference)
        {
            bytes.end(EndCode::Aborted);
            return;
        }
        view.pending = None;
        match uploaded {
            Ok(mut upload) if bytes.ended().is_none() => {
                if let Some(space) = Arc::get_mut(&mut upload.space) {
                    space.shorten(upload.arrived);
                }
                self.replace(&mut view, vec![item], 0, Some(upload));
                drop(view);
                self.handle.changed();
                bytes.end(EndCode::Ok);
            }
            Ok(_) => {}
            Err(error) if bytes.ended().is_none() => {
                view.notice = Some(format!("Drop failed: {}", error.message));
                view.changed();
                drop(view);
                let _ = bytes.write_all(error.message.as_bytes());
                bytes.end(EndCode::Policy);
            }
            Err(_) => {}
        }
    }

    fn draw(&self, screen: Screen) -> Result<(), String> {
        lock(&self.view).screen = Some(screen.handle());
        let _ = screen.write(b"\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h");
        let mut rendered = None;
        let mut page = preview::Page::default();
        loop {
            let state = self.frame();
            let size = screen.size();
            let key = (state.revision, size, state.stamp());
            if rendered != Some(key) {
                page = state.render(&screen, size);
                rendered = Some(key);
            }
            match screen.wait(Some(REFRESH)) {
                Waited::Event(ScreenEvent::Input(bytes)) => {
                    if self.navigate(state.revision, &page, &bytes) {
                        self.handle.changed();
                    }
                }
                Waited::Event(
                    ScreenEvent::Resized(_) | ScreenEvent::Recolored(_) | ScreenEvent::RedrawAsked,
                ) => {
                    rendered = None;
                }
                Waited::Event(ScreenEvent::Woken) => {}
                Waited::Elapsed => {
                    let mut view = lock(&self.view);
                    if view.pending.as_ref().is_some_and(|pending| {
                        pending.stream.is_none() && pending.expires <= Instant::now()
                    }) {
                        view.cancel(EndCode::Aborted);
                    }
                }
                Waited::Closed => break,
            }
        }
        lock(&self.view).screen = None;
        Ok(())
    }

    fn save(&self, folder: &Folder) -> Result<bool, NotSaved> {
        self.save_at(folder, Instant::now())
    }

    fn committed(&self) {
        let Some((upload, prepared)) = lock(&self.prepared).take() else {
            return;
        };
        let missing = prepared.missing.clone();
        self.replaces_received.store(
            upload.is_some() && !missing.is_everything(),
            Ordering::Release,
        );
        let Some(upload) = upload else {
            return;
        };
        upload.committed(prepared);
        let is_whole = missing.is_empty();
        let mut view = lock(&self.view);
        if view.shows(&upload) {
            view.show_missing(missing);
            if is_whole
                && view.waiting.is_none()
                && let Some(unsaved) = &self.unsaved
            {
                upload.stay(false);
                unsaved.forget(self.surface);
            }
        }
    }

    fn left_out(&self) -> LeftOut {
        self.left_out_at(Instant::now())
    }

    fn stop(&self) {
        lock(&self.view).cancel(EndCode::SurfaceClosed);
    }

    fn removed(&self) {
        let mut view = lock(&self.view);
        view.cancel(EndCode::SurfaceClosed);
        if let Some(upload) = &view.upload {
            upload.stay(false);
        }
        if let Some(unsaved) = &self.unsaved {
            if view.waiting.is_some() {
                unsaved.discard(self.surface);
            }
            unsaved.forget(self.surface);
        }
    }
}

impl Running {
    fn take_back(&self) -> bool {
        let Some(unsaved) = &self.unsaved else {
            return false;
        };
        if lock(&self.view).waiting.is_none() {
            return false;
        }
        let left = unsaved.left(self.surface, &self.stored);
        let mut view = lock(&self.view);
        if view.waiting.is_none() || view.pending.is_some() {
            return false;
        }
        match left {
            Left::Waiting(_) => return false,
            Left::Nothing => {}
            Left::Gone(note) => {
                unsaved.give_up(self.surface, &note);
                unsaved.delete(&note);
            }
            Left::Found(found) => {
                let (note, received) = *found;
                view.replace(vec![note.item], 0, Some(Arc::new(received)));
                view.waiting = None;
                return true;
            }
        }
        view.waiting = None;
        view.notice = unsaved.tell_what_was_lost(self.surface);
        view.changed();
        false
    }

    fn keeper(&self, now: Instant) -> Keeper<'_> {
        Keeper {
            budget: &self.budget,
            replaces_received: self.replaces_received.load(Ordering::Acquire),
            now,
        }
    }

    fn save_at(&self, folder: &Folder, now: Instant) -> Result<bool, NotSaved> {
        self.take_back();
        let (mut saved, upload) = {
            let view = lock(&self.view);
            (view.saved.clone(), view.upload.clone())
        };
        lock(&self.prepared).take();
        if let Some(upload) = &upload {
            if upload.check() {
                lock(&self.view).changed();
            }
            let checks = lock(&upload.checks);
            saved.received_damaged = checks.damaged.clone();
            saved.received_unchecked = checks.uncheckable;
        }
        let sync = |upload: &Received| {
            if let Some(unsaved) = &self.unsaved {
                upload.sync_once(unsaved);
            }
        };
        let prepared = match &upload {
            Some(upload) => upload.keep(&self.keeper(now), folder).map_err(|refused| {
                sync(upload);
                if let Some(unread) = refused.unread {
                    let mut view = lock(&self.view);
                    if view.shows(upload) {
                        view.show_missing(unread);
                    }
                }
                refused.why
            })?,
            None => Prepared::default(),
        };
        if let Some(upload) = upload.as_ref().filter(|_| !prepared.missing.is_empty()) {
            sync(upload);
        }
        saved.received_missing = prepared.missing.clone();
        saved.received_folder_size = prepared.folder_size;
        saved.received_from = upload
            .as_ref()
            .and_then(|upload| Some(upload.staging()?.id().to_owned()));
        let data = serde_json::to_vec(&saved).map_err(show_error)?;
        if data.len() as u64 > MAX_SAVED {
            return Err(show_error("The viewer snapshot is too large.").into());
        }
        folder.new_file(OsStr::new(STATE), &data)?;
        *lock(&self.prepared) = Some((upload, prepared));
        Ok(true)
    }

    fn replace(&self, view: &mut View, items: Vec<Item>, index: usize, upload: Option<Received>) {
        if let Some(replaced) = &view.upload {
            replaced.stay(false);
        }
        let mut notice = None;
        let waited = view.waiting.take().is_some();
        if let Some(unsaved) = &self.unsaved {
            if waited {
                unsaved.discard(self.surface);
            }
            let noted = upload
                .as_ref()
                .and_then(|upload| Some((upload, Note::of(self.surface, items.first()?, upload)?)));
            match noted.map(|(upload, note)| (upload, unsaved.write(self.surface, &note))) {
                Some((upload, Ok(()))) => upload.stay(true),
                Some((_, Err(error))) => {
                    unsaved.forget(self.surface);
                    notice = Some(format!(
                        "This item is lost if the server stops before it is saved: {error}"
                    ));
                }
                None => unsaved.forget(self.surface),
            }
        }
        view.replace(items, index, upload.map(Arc::new));
        view.notice = notice;
    }

    fn left_out_at(&self, now: Instant) -> LeftOut {
        if self.take_back() {
            return LeftOut::ReadableAgain;
        }
        let (upload, waits) = {
            let view = lock(&self.view);
            (view.upload.clone(), view.waiting.is_some())
        };
        let left_out = upload.map_or(LeftOut::Nothing, |upload| {
            upload.left_out(&self.keeper(now))
        });
        if waits && left_out == LeftOut::Nothing {
            return LeftOut::UnreadableForLong;
        }
        left_out
    }

    fn show_inline(&self, item: Item, content: Vec<u8>) -> Result<(), ServeError> {
        let arrived = content.len() as u64;
        let mut view = lock(&self.view);
        let space = Space::take(&self.stored, arrived, view.space_to_give_back())?;
        let upload = Received::of(ReceivedContent::Inline(content), Arc::new(space), arrived);
        self.replace(&mut view, vec![item], 0, Some(upload));
        Ok(())
    }

    fn await_drop(&self, item: Item, caller: Option<SurfaceCaller>) -> Result<Value, ServeError> {
        let name = item
            .name
            .as_deref()
            .ok_or_else(|| show_error("A streamed file needs a name."))?;
        paneflow_files::check_name(name).map_err(show_error)?;
        if item.size.is_some_and(|size| size > MAX_DROP) {
            return Err(show_error("A streamed drop cannot exceed 100 MB."));
        }
        let home = self
            .home
            .as_deref()
            .ok_or_else(|| show_error("The viewer has no directory for streamed drops."))?;
        let client = caller
            .and_then(|caller| caller.client_id)
            .ok_or_else(|| show_error("A streamed drop needs an identified client."))?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(show_error)?;
        let key = u128::from_be_bytes(random);
        let reference = format!("viewer-drop:{key:032x}");
        let size = item.size.unwrap_or(MAX_DROP);
        paneflow_home::create_private_dir_all(home).map_err(show_error)?;
        Destination::find(home, true, 1)
            .and_then(|destination| destination.check(size, ROOM_LEFT_FREE, false))
            .map_err(show_error)?;
        let mut view = lock(&self.view);
        let space = Space::take(&self.stored, size, view.space_to_give_back())?;
        view.cancel(EndCode::Aborted);
        view.pending = Some(Pending {
            reference: reference.clone(),
            client,
            item,
            expires: Instant::now() + PENDING_FOR,
            space: Arc::new(space),
            stream: None,
        });
        Ok(json!(Dropped {
            send: vec![ItemToSend { item: 0, reference }]
        }))
    }

    fn receive(
        &self,
        bytes: &ByteStream,
        space: Arc<Space>,
        arriving: Arriving,
    ) -> Result<Received, ServeError> {
        let home = self
            .home
            .as_deref()
            .ok_or_else(|| show_error("No directory for streamed drops."))?;
        receive_content(bytes, home, &self.budget, space, arriving)
    }

    fn frame(&self) -> Frame {
        let view = lock(&self.view);
        let saved = &view.saved;
        let first = saved.index.saturating_sub(5);
        let current = saved.items.get(saved.index);
        let checked = || {
            let upload = view.upload.as_ref()?;
            upload.what_the_checks_say(current?.title())
        };
        let notice = view.notice.clone().or_else(|| view.waiting.clone());
        Frame {
            revision: view.revision,
            current: current.cloned(),
            index: saved.index,
            total: saved.items.len(),
            offset: saved.offset,
            items: if saved.navigator {
                saved
                    .items
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(16)
                    .map(|(index, item)| (index, item.title().to_string()))
                    .collect()
            } else {
                Vec::new()
            },
            upload: view.upload.clone(),
            notice: notice.or_else(checked),
            missing: Arc::clone(&view.missing),
        }
    }

    fn navigate(&self, revision: u64, page: &preview::Page, bytes: &[u8]) -> bool {
        let mut view = lock(&self.view);
        if view.revision != revision {
            return false;
        }
        let saved = &mut view.saved;
        if saved.items.is_empty() {
            return false;
        }
        let old = (saved.index, saved.offset, saved.navigator);
        let last = saved.items.len() - 1;
        match bytes {
            b"]" => saved.index = (saved.index + 1).min(last),
            b"[" => saved.index = saved.index.saturating_sub(1),
            b"}" => saved.index = last,
            b"{" => saved.index = 0,
            b"n" => saved.navigator = !saved.navigator,
            b"\x1b[5~" | b"\x1b[A" | b"k" if saved.offset > 0 => saved.offset = page.previous,
            b"\x1b[6~" | b"\x1b[B" | b"j" | b" " => {
                if let Some(next) = page.next {
                    saved.offset = next;
                }
            }
            b"\x1b[H" | b"\x1b[1~" | b"g" => saved.offset = 0,
            mouse if mouse.starts_with(b"\x1b[<64;") => saved.offset = page.previous,
            mouse if mouse.starts_with(b"\x1b[<65;") => {
                if let Some(next) = page.next {
                    saved.offset = next;
                }
            }
            _ => {}
        }
        if saved.index != old.0 {
            saved.offset = 0;
        }
        let changed = (saved.index, saved.offset, saved.navigator) != old;
        if changed {
            view.changed();
        }
        changed
    }
}

struct Frame {
    revision: u64,
    current: Option<Item>,
    index: usize,
    total: usize,
    offset: u64,
    items: Vec<(usize, String)>,
    upload: Option<Arc<Received>>,
    notice: Option<String>,
    missing: Arc<Missing>,
}

impl Frame {
    fn stamp(&self) -> Option<(u64, Option<SystemTime>)> {
        let path = self.current.as_ref()?.path.as_deref()?;
        if !path.is_absolute() {
            return None;
        }
        let _local = paneflow_git::shares::refuse_indirect_shares(path).ok()?;
        let info = std::fs::metadata(path).ok()?;
        Some((info.len(), info.modified().ok()))
    }

    fn page(&self, rows: usize, cols: usize) -> io::Result<preview::Page> {
        let Some(item) = &self.current else {
            return Ok(preview::Page {
                lines: vec!["No file is open.".into()],
                ..preview::Page::default()
            });
        };
        if self.missing.is_everything() {
            return Ok(preview::Page {
                lines: vec![preview::unreadable(item.title(), cols)],
                ..preview::Page::default()
            });
        }
        if let Some(upload) = &self.upload {
            return match &upload.content {
                ReceivedContent::Inline(bytes) => preview::file(
                    Cursor::new(bytes),
                    Path::new(item.title()),
                    None,
                    self.offset,
                    rows,
                    cols,
                ),
                ReceivedContent::File { file, .. } => preview::file(
                    lock(file).try_clone()?,
                    Path::new(item.title()),
                    None,
                    self.offset,
                    rows,
                    cols,
                ),
                ReceivedContent::Folder(folder) => {
                    let damaged = &lock(&upload.checks).damaged;
                    preview::directory(
                        &folder.path,
                        (&self.missing, damaged),
                        self.offset,
                        rows,
                        cols,
                    )
                }
                ReceivedContent::Gone => Err(io::ErrorKind::NotFound.into()),
            };
        }
        if let Some(text) = &item.data {
            return preview::file(
                Cursor::new(text),
                Path::new(item.title()),
                None,
                self.offset,
                rows,
                cols,
            );
        }
        if !item.can_be_opened() && !item.was_dropped_as_text() {
            return Err(io::Error::other(
                "The viewer does not support this item kind.",
            ));
        }
        let path = item
            .path
            .as_deref()
            .ok_or_else(|| io::Error::other("The item has no path."))?;
        if !path.is_absolute() {
            return Err(io::Error::other("The item needs an absolute path."));
        }
        let _local =
            paneflow_git::shares::refuse_indirect_shares(path).map_err(io::Error::other)?;
        if std::fs::metadata(path)?.is_dir() && item.kind.as_deref() != Some("file") {
            let none = &Missing::default();
            return preview::directory(path, (none, none), self.offset, rows, cols);
        }
        if item.is_a_folder() {
            return Err(io::Error::other("The item is not a folder."));
        }
        preview::file(
            preview::open(path)?,
            path,
            item.mime.as_deref(),
            self.offset,
            rows,
            cols,
        )
    }

    fn render(&self, screen: &Screen, size: ScreenSize) -> preview::Page {
        use std::fmt::Write as _;
        let cols = usize::from(size.cols).max(1);
        let rows = usize::from(size.rows).saturating_sub(2).max(1);
        let sidebar = self.items.len() > 1 && cols >= 65;
        let width = if sidebar { cols - 27 } else { cols };
        let page = self
            .page(rows, width)
            .unwrap_or_else(|error| preview::Page {
                lines: vec![preview::clean(&error.to_string(), width)],
                ..preview::Page::default()
            });
        let mut text = String::from("\x1b_Ga=d,d=A,q=2\x1b\\\x1b[2J\x1b[H\x1b[1m");
        if let Some(item) = &self.current {
            let title = format!("{} · {}/{}", item.title(), self.index + 1, self.total);
            text.push_str(&preview::name(&title, cols));
        } else {
            text.push_str("File Viewer");
        }
        text.push_str("\x1b[0m\r\n");
        for line in page.lines.iter().take(rows) {
            let _ = write!(text, "{line}\x1b[0m\r\n");
        }
        if sidebar {
            for (row, (index, name)) in self.items.iter().take(rows).enumerate() {
                let label = if *index == self.index {
                    format!("› {name}")
                } else {
                    format!("  {name}")
                };
                let _ = write!(
                    text,
                    "\x1b[{};{}H{}",
                    row + 2,
                    width + 2,
                    preview::name(&label, 25)
                );
            }
        }
        if let Some(notice) = &self.notice {
            let _ = write!(
                text,
                "\x1b[{};1H{}",
                size.rows,
                preview::clean(notice, cols)
            );
        } else if self.total > 1 {
            let _ = write!(
                text,
                "\x1b[{};1H{}",
                size.rows,
                preview::clean("[ ] Items    { } First / last    n Navigator", cols)
            );
        }
        let _ = screen.write(text.as_bytes());
        if let Some(graphic) = &page.graphic {
            let _ = screen.write(b"\x1b[3;1H");
            let _ = preview::write_image(screen, graphic);
        }
        page
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_drop_that_failed_gives_its_space_back_once() {
        let home = tempfile::tempdir().unwrap();
        let stored = Arc::new(AtomicU64::new(0));
        let _others = Space::take(&stored, MAX_STORED - 10, 0).unwrap();
        let space = Arc::new(Space::take(&stored, 10, 0).unwrap());
        let view = View {
            saved: Saved::default(),
            upload: None,
            pending: Some(Pending {
                reference: "failing".into(),
                client: "client".into(),
                item: Item::default(),
                expires: Instant::now() + PENDING_FOR,
                space: Arc::clone(&space),
                stream: None,
            }),
            screen: None,
            revision: 0,
            notice: None,
            waiting: None,
            missing: Arc::default(),
        };
        let received = receive_content(
            b"not an archive".as_slice(),
            home.path(),
            &Arc::default(),
            space,
            Arriving::File,
        );
        assert!(received.is_err());
        assert!(Space::take(&stored, 11, view.space_to_give_back()).is_err());
        assert!(Space::take(&stored, 10, view.space_to_give_back()).is_ok());
        drop(view);
        assert_eq!(stored.load(Ordering::Relaxed), MAX_STORED - 10);
    }
}
