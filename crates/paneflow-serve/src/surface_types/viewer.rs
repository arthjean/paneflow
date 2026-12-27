mod preview;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{
    INLINE_DATA, OpenFormat, OpenRank, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_api::methods::terminal_files::{Dropped, ItemToSend};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_files::{
    Budget, Destination, Plan, ROOM_LEFT_FREE, Reason, RetainedFile, RetainedFolder, Staged, Totals,
};
use paneflow_home::held::Folder;
use paneflow_host::drawn::{Screen, ScreenEvent, ScreenHandle, ScreenSize, Waited};
use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream, EndCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{RunningSurface, Starting, SurfaceCaller, SurfaceDriver, SurfaceHandle, SurfaceStream};
use crate::registry::ServeError;
use crate::surface_states::NotSaved;

const STATE: &str = "viewer.json";
const UPLOAD: &str = "content";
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
}

impl Viewer {
    pub(crate) fn hosted(home: &Path, budget: Arc<Budget>) -> Self {
        let home = home.join("viewer-drops");
        let interrupted = paneflow_files::left_behind(&home.join("journal"));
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
                    "data": {"type": "string"},
                    "size": {"type": "integer", "minimum": 0}
                },
                "additionalProperties": false
            }
        }
    });
    if open {
        properties["index"] = json!({"type": "integer", "minimum": 0});
    } else {
        properties["items"]["items"]["properties"]["data"]["description"] = json!(INLINE_DATA);
    }
    json!({"type": "object", "required": ["items"], "properties": properties, "additionalProperties": false})
}

impl SurfaceDriver for Viewer {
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

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        running(
            starting,
            self.home.clone(),
            Arc::clone(&self.budget),
            Arc::clone(&self.stored),
        )
    }
}

pub(super) fn markdown(starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
    running(starting, None, Arc::default(), Arc::default())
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

    fn supported(&self) -> bool {
        matches!(
            self.kind.as_deref(),
            None | Some("file" | "directory" | "data" | "text")
        )
    }

    fn check(&self) -> Result<(), ServeError> {
        if self.data.is_some() {
            return Ok(());
        }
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
}

#[derive(Deserialize)]
struct Items {
    items: Vec<Item>,
    #[serde(default)]
    index: usize,
}

struct Received {
    content: ReceivedContent,
    _space: Space,
}

enum ReceivedContent {
    File {
        file: Mutex<File>,
        _temporary: Option<RetainedFile>,
    },
    Folder(RetainedFolder),
    Inline(Vec<u8>),
}

struct Space {
    used: Arc<AtomicU64>,
    size: u64,
}

impl Space {
    fn take(used: &Arc<AtomicU64>, size: u64) -> Result<Self, ServeError> {
        used.try_update(Ordering::Relaxed, Ordering::Relaxed, |total| {
            total.checked_add(size).filter(|total| *total <= MAX_STORED)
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
    space: Option<Space>,
    stream: Option<Arc<ByteStream>>,
}

struct View {
    saved: Saved,
    upload: Option<Arc<Received>>,
    pending: Option<Pending>,
    screen: Option<ScreenHandle>,
    revision: u64,
    notice: Option<String>,
}

impl View {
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
        self.upload = upload;
        self.notice = None;
        self.changed();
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
}

fn running(
    starting: Starting,
    home: Option<PathBuf>,
    budget: Arc<Budget>,
    stored: Arc<AtomicU64>,
) -> Result<Arc<dyn RunningSurface>, ServeError> {
    let (saved, upload) = if let Some(folder) = &starting.saved {
        let mut bytes = Vec::new();
        folder
            .file(OsStr::new(STATE))
            .map_err(show_error)?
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
        let upload = if saved.received {
            let file = folder.file(OsStr::new(UPLOAD)).map_err(show_error)?;
            let size = if let Some(size) = saved.received_folder_size {
                size
            } else {
                file.metadata().map_err(show_error)?.len()
            };
            if size > MAX_DROP {
                return Err(show_error("The saved viewer content is too large."));
            }
            let space = Space::take(&stored, size)?;
            let received = if saved.received_folder_size.is_some() {
                let home = home
                    .as_deref()
                    .ok_or_else(|| show_error("The viewer has no directory for streamed drops."))?;
                receive_content(file, home, &budget, space, true)?
            } else {
                Received {
                    content: ReceivedContent::File {
                        file: Mutex::new(file),
                        _temporary: None,
                    },
                    _space: space,
                }
            };
            Some(Arc::new(received))
        } else {
            None
        };
        (saved, upload)
    } else {
        let items = starting
            .definition
            .path
            .map(|path| Item {
                path: Some(PathBuf::from(path)),
                ..Item::default()
            })
            .into_iter()
            .collect();
        (
            Saved {
                items,
                navigator: true,
                ..Saved::default()
            },
            None,
        )
    };
    Ok(Arc::new(Running {
        view: Mutex::new(View {
            saved,
            upload,
            pending: None,
            screen: None,
            revision: 0,
            notice: None,
        }),
        handle: starting.handle,
        home,
        budget,
        stored,
    }))
}

fn show_error(error: impl std::fmt::Display) -> ServeError {
    ServeError::invalid_params(error.to_string())
}

fn receive_content(
    input: impl Read,
    home: &Path,
    budget: &Arc<Budget>,
    mut space: Space,
    folder: bool,
) -> Result<Received, ServeError> {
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
    let content = if folder {
        ReceivedContent::Folder(retained.retain_only_folder().map_err(show_error)?)
    } else {
        let retained = retained.retain_only_file().map_err(show_error)?;
        let file = retained.file.try_clone().map_err(show_error)?;
        let arrived = file.metadata().map_err(show_error)?.len();
        if arrived > size {
            return Err(show_error("The dropped file exceeded its reserved size."));
        }
        space.shorten(arrived);
        ReceivedContent::File {
            file: Mutex::new(file),
            _temporary: Some(retained),
        }
    };
    Ok(Received {
        content,
        _space: space,
    })
}

impl RunningSurface for Running {
    fn event(&self, event: &SurfaceEvent) -> Result<bool, ServeError> {
        if self.home.is_some()
            && let SurfaceEvent::Paste {
                text,
                require_bracketed: false,
            } = event
        {
            lock(&self.view).replace(
                vec![Item {
                    kind: Some("data".into()),
                    data: Some(text.clone()),
                    ..Item::default()
                }],
                0,
                None,
            );
            self.handle.changed();
            return Ok(true);
        }
        Ok(false)
    }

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
                if !selected.supported() {
                    return Ok(json!({"declined": true}));
                }
                selected.check()?;
                lock(&self.view).replace(items, index, None);
                self.handle.changed();
                Ok(json!({}))
            }
            "drop" => {
                if items.is_empty() {
                    return Err(show_error("Drop at least one item."));
                }
                let mut item = items.swap_remove(0);
                item.mime = None;
                if item.path.is_some() {
                    item.data = None;
                }
                if !item.supported() {
                    return Ok(json!({"declined": true}));
                }
                let upload = if let Some(encoded) = item.data.take() {
                    item.name.get_or_insert_with(|| DROPPED_TEXT.into());
                    Some(Arc::new(self.decode(&encoded)?))
                } else if item.path.is_some() {
                    item.check()?;
                    None
                } else {
                    return self.await_drop(item, caller);
                };
                lock(&self.view).replace(vec![item], 0, upload);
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
            let Some(space) = pending.space.take() else {
                bytes.end(EndCode::RefNotFound);
                return;
            };
            pending.stream = Some(Arc::clone(&bytes));
            (pending.item.clone(), space)
        };
        let uploaded = self.receive(&bytes, space, item.kind.as_deref() == Some("directory"));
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
            Ok(upload) if bytes.ended().is_none() => {
                view.replace(vec![item], 0, Some(Arc::new(upload)));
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
        let (mut saved, upload) = {
            let view = lock(&self.view);
            (view.saved.clone(), view.upload.clone())
        };
        if let Some(upload) = upload {
            let output = folder.new_private_file(OsStr::new(UPLOAD))?;
            match &upload.content {
                ReceivedContent::File { file, .. } => {
                    let mut file = lock(file);
                    file.seek(SeekFrom::Start(0))?;
                    io::copy(&mut (&mut *file).take(MAX_DROP), &mut output.file())?;
                }
                ReceivedContent::Inline(bytes) => {
                    output.file().write_all(bytes)?;
                }
                ReceivedContent::Folder(retained) => {
                    let share = self
                        .budget
                        .share()
                        .map_err(|error| NotSaved::ForNow(error.to_string()))?;
                    let plan =
                        Plan::new(std::slice::from_ref(&retained.path), true, share, &|| true)
                            .map_err(|problem| match problem.reason {
                                Reason::BadName | Reason::BadPath | Reason::Unsupported => {
                                    NotSaved::Refused(problem.message)
                                }
                                _ => NotSaved::ForNow(problem.message),
                            })?;
                    if plan.totals().size > MAX_DROP {
                        return Err(show_error("The saved viewer content is too large.").into());
                    }
                    if plan.pack(output.file())? > 0 {
                        return Err(NotSaved::ForNow(
                            "a file of the received folder cannot be read".into(),
                        ));
                    }
                    saved.received_folder_size = Some(plan.totals().size);
                }
            }
        }
        let data = serde_json::to_vec(&saved).map_err(show_error)?;
        if data.len() as u64 > MAX_SAVED {
            return Err(show_error("The viewer snapshot is too large.").into());
        }
        folder.new_file(OsStr::new(STATE), &data)?;
        Ok(true)
    }

    fn stop(&self) {
        lock(&self.view).cancel(EndCode::SurfaceClosed);
    }
}

impl Running {
    fn decode(&self, encoded: &str) -> Result<Received, ServeError> {
        let bytes = STANDARD.decode(encoded).map_err(show_error)?;
        let space = Space::take(&self.stored, bytes.len() as u64)?;
        Ok(Received {
            content: ReceivedContent::Inline(bytes),
            _space: space,
        })
    }

    fn await_drop(&self, item: Item, caller: Option<SurfaceCaller>) -> Result<Value, ServeError> {
        if !matches!(item.kind.as_deref(), Some("file" | "directory")) {
            return Err(show_error(
                "Only a regular file or folder can be streamed to the viewer.",
            ));
        }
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
        let space = Space::take(&self.stored, size)?;
        let mut view = lock(&self.view);
        view.cancel(EndCode::Aborted);
        view.pending = Some(Pending {
            reference: reference.clone(),
            client,
            item,
            expires: Instant::now() + PENDING_FOR,
            space: Some(space),
            stream: None,
        });
        Ok(json!(Dropped {
            send: vec![ItemToSend { item: 0, reference }]
        }))
    }

    fn receive(
        &self,
        bytes: &ByteStream,
        space: Space,
        folder: bool,
    ) -> Result<Received, ServeError> {
        let home = self
            .home
            .as_deref()
            .ok_or_else(|| show_error("No directory for streamed drops."))?;
        receive_content(bytes, home, &self.budget, space, folder)
    }

    fn frame(&self) -> Frame {
        let view = lock(&self.view);
        let saved = &view.saved;
        let first = saved.index.saturating_sub(5);
        Frame {
            revision: view.revision,
            current: saved.items.get(saved.index).cloned(),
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
            notice: view.notice.clone(),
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
        if !item.supported() {
            return Err(io::Error::other(
                "The viewer does not support this item kind.",
            ));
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
                    preview::directory(&folder.path, self.offset, rows, cols)
                }
            };
        }
        if let Some(text) = &item.data {
            let at = usize::try_from(self.offset)
                .unwrap_or(usize::MAX)
                .min(text.len());
            return Ok(preview::text(
                &text.as_bytes()[at..],
                Path::new(item.title()),
                None,
                at as u64,
                text.len() as u64,
                rows,
                cols,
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
            return preview::directory(path, self.offset, rows, cols);
        }
        if item.kind.as_deref() == Some("directory") {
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
            text.push_str(&preview::clean(&title, cols));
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
                    preview::clean(&label, 25)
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
