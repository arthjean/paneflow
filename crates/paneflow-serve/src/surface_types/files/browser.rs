mod drop;
mod listing;
pub(super) use drop::IncomingDrop;

use std::collections::{BTreeMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::methods::files::{DOWNLOAD, FileKind};
use paneflow_api::methods::surface_type::{
    DragCell, DragItem, DragParams, Dragged, SurfaceMethod, SurfaceVariant, drag_method,
};
use paneflow_home::held::Folder;
use paneflow_host::drawn::{Screen, ScreenHandle};
use ratatui_core::style::{Modifier, Style};
use serde_json::{Map, Value, json};

use super::{RunningSurface, ServeError, Service, Starting, refused};
use crate::canvas::{
    self, Drawing, Event, Flow, Input, Key, Modifiers, MouseButton, Page, PointerAction,
};
use crate::surface_types::{SurfaceHandle, SurfaceStream};
use listing::{Listing, Saved};

const STATE_FILE: &str = "browser.json";
const HEADER: u16 = 2;

pub(super) fn variant() -> SurfaceVariant {
    SurfaceVariant {
        name: "browser".into(),
        variant: "files.browser".into(),
        title: "File Browser".into(),
        description: "Browse the server's files in a pane.".into(),
        options_schema: Some(paneflow_api::methods::files::options_schema()),
        ui: vec!["terminal".into()],
        drag: vec!["file".into(), "directory".into()],
        drop: vec!["file".into(), "directory".into()],
        ..SurfaceVariant::default()
    }
}

const ACTIONS: &[(&str, &str, &str)] = &[
    ("select_next", "Down", "Select the next entry"),
    ("select_previous", "Up", "Select the previous entry"),
    ("page_down", "PageDown", "Move down by a page"),
    ("page_up", "PageUp", "Move up by a page"),
    ("select_first", "Home", "Select the first entry"),
    ("select_last", "End", "Select the last entry"),
    ("open_entry", "Enter", "Open the entry"),
    ("enter_folder", "Right", "Enter the folder"),
    ("go_parent", "Left", "Go to the parent folder"),
    ("go_home", "~", "Go to the home folder"),
    ("go_to", ":", "Go to a folder"),
    ("toggle_hidden", ".", "Toggle hidden entries"),
    ("reload", "r", "Reload the folder"),
    ("rename", "F2", "Rename the entry"),
    ("filter", "/", "Filter by name"),
    ("clear_filter", "Escape", "Clear the filter"),
    ("cancel_read", "Escape", "Cancel the directory read"),
    ("copy_path", "y", "Copy the entry path"),
    ("copy_folder_path", "Y", "Copy the folder path"),
    ("close", "q", "Close the browser"),
    ("shortcuts", "?", "Show available shortcuts"),
];

pub(super) fn methods() -> BTreeMap<String, SurfaceMethod> {
    let mut described: BTreeMap<_, _> = ACTIONS
        .iter()
        .map(|&(name, _, title)| {
            let path = json!({"type": "string"});
            let text = json!({"type": "string"});
            let input_schema = match name {
                "open_entry" | "enter_folder" | "copy_path" => {
                    json!({"type": "object", "properties": {"path": path}, "additionalProperties": false})
                }
                "go_to" => {
                    json!({"type": "object", "properties": {"path": path}, "required": ["path"], "additionalProperties": false})
                }
                "rename" => {
                    json!({"type": "object", "properties": {"path": path, "name": text}, "required": ["name"], "additionalProperties": false})
                }
                "filter" => {
                    json!({"type": "object", "properties": {"text": text}, "required": ["text"], "additionalProperties": false})
                }
                _ => json!({"type": "object", "additionalProperties": false}),
            };
            (
                name.into(),
                SurfaceMethod {
                    description: title.into(),
                    input_schema,
                    output_schema: json!({"type": "object"}),
                    actions: Vec::new(),
                },
            )
        })
        .collect();
    described.insert(
        "selected".into(),
        SurfaceMethod {
            description: "Read the selected file or folder.".into(),
            input_schema: json!({"type": "object", "additionalProperties": false}),
            output_schema: json!({"type": "object"}),
            actions: Vec::new(),
        },
    );
    described.insert("drag".into(), drag_method());
    described.insert(
        "drop".into(),
        SurfaceMethod {
            description: "Copy the dropped files and folders into the folder shown.".into(),
            input_schema: json!({"type": "object", "required": ["items"], "properties": {
                "at": {"type": "object"},
                "items": {"type": "array", "minItems": 1, "maxItems": 1000, "items": {
                    "type": "object", "required": ["kind"], "properties": {
                        "kind": {"enum": ["file", "directory", "data"]},
                        "path": {"type": "string"}, "name": {"type": "string"},
                        "size": {"type": "integer", "minimum": 0}
                    }
                }}
            }}),
            output_schema: json!({"type": "object"}),
            actions: Vec::new(),
        },
    );
    described
}

#[derive(Default)]
struct Read {
    requested: Option<FolderRead>,
    jobs: VecDeque<FileJob>,
    done: bool,
}

struct FolderRead {
    generation: u64,
    folder: PathBuf,
    selected: Option<OsString>,
}

enum FileJob {
    Open { path: PathBuf, folders_only: bool },
    Rename { path: PathBuf, name: String },
}

struct BrowserState {
    rows: Mutex<Listing>,
    request: Mutex<Read>,
    pending: Condvar,
    generation: AtomicU64,
    screen: Mutex<Option<ScreenHandle>>,
    clipboard: Mutex<Option<String>>,
    handle: SurfaceHandle,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BrowserState {
    fn schedule(&self, folder: PathBuf, selected: Option<OsString>) {
        let mut rows = lock(&self.rows);
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        rows.error = None;
        rows.loading = true;
        lock(&self.request).requested = Some(FolderRead {
            generation,
            folder,
            selected,
        });
        drop(rows);
        self.pending.notify_one();
        self.changed();
    }

    fn cancel(&self) {
        let mut rows = lock(&self.rows);
        self.generation.fetch_add(1, Ordering::AcqRel);
        lock(&self.request).requested = None;
        rows.loading = false;
        drop(rows);
        self.changed();
    }

    fn queue(&self, job: FileJob) -> Result<(), ServeError> {
        let mut reader = lock(&self.request);
        if reader.done || reader.jobs.len() >= 16 {
            return Err(ServeError::invalid_params(
                "the browser cannot start another file action",
            ));
        }
        reader.jobs.push_back(job);
        drop(reader);
        self.pending.notify_one();
        Ok(())
    }

    fn read_folders(self: Arc<Self>) {
        loop {
            let mut reader = lock(&self.request);
            while !reader.done && reader.requested.is_none() && reader.jobs.is_empty() {
                reader = self
                    .pending
                    .wait(reader)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if reader.done {
                break;
            }
            let Some(FolderRead {
                generation,
                folder,
                selected,
            }) = reader.requested.take()
            else {
                let job = reader.jobs.pop_front();
                drop(reader);
                if let Some(job) = job
                    && let Err(error) = self.run(job)
                {
                    self.fail(&error.message);
                }
                continue;
            };
            drop(reader);
            let result = listing::scan(&folder, &self.generation, generation);
            let mut rows = lock(&self.rows);
            if self.generation.load(Ordering::Acquire) == generation {
                if rows.saved.folder != folder {
                    match result {
                        Ok(entries) => {
                            rows.saved.folder = folder;
                            rows.saved.filter.clear();
                            rows.saved.selected = selected;
                            rows.offset = 0;
                            rows.install(Ok(entries));
                        }
                        Err(error) => {
                            rows.error =
                                Some(format!("{}: {error}", paneflow_files::shown(&folder)));
                            rows.loading = false;
                        }
                    }
                } else {
                    rows.saved.selected = selected;
                    rows.install(result);
                }
                drop(rows);
                self.changed();
            }
        }
    }

    fn run(&self, job: FileJob) -> Result<(), ServeError> {
        match job {
            FileJob::Open { path, folders_only } => {
                let _local = paneflow_git::shares::refuse_indirect_shares(&path)
                    .map_err(ServeError::invalid_params)?;
                let metadata = fs::metadata(&path).map_err(|error| {
                    refused(paneflow_files::Problem::of(
                        &error,
                        &paneflow_files::shown(&path),
                    ))
                })?;
                if metadata.is_dir() {
                    self.schedule(path, None);
                } else if folders_only {
                    return Err(ServeError::invalid_params(
                        "the selected entry is not a folder",
                    ));
                } else if metadata.is_file() {
                    self.handle.open_file(&path)?;
                } else {
                    self.copy(&path);
                }
            }
            FileJob::Rename { path, name } => {
                let _local = paneflow_git::shares::refuse_indirect_shares(&path)
                    .map_err(ServeError::invalid_params)?;
                let renamed = paneflow_files::rename(&path, &name).map_err(refused)?;
                let folder = lock(&self.rows).saved.folder.clone();
                let exact_folder = paneflow_files::resolve(&folder, &folder, "").ok();
                if renamed.parent() == Some(folder.as_path())
                    || exact_folder
                        .as_deref()
                        .is_some_and(|exact| renamed.parent() == Some(exact))
                {
                    self.schedule(folder, renamed.file_name().map(OsStr::to_os_string));
                }
            }
        }
        Ok(())
    }

    fn changed(&self) {
        self.handle.changed();
        if let Some(screen) = &*lock(&self.screen) {
            screen.wake();
        }
    }

    fn copy(&self, path: &Path) {
        let text = paneflow_files::shown(path);
        *lock(&self.clipboard) = Some(text);
        self.changed();
    }

    fn fail(&self, reason: &str) {
        lock(&self.rows).error = Some(reason.into());
        self.changed();
    }
}

pub(super) struct Browser {
    files: Service,
    state: Arc<BrowserState>,
}

impl Browser {
    pub(super) fn start(files: Service, starting: Starting) -> Result<Self, ServeError> {
        let saved = starting
            .saved
            .as_ref()
            .map(|folder| folder.read(OsStr::new(STATE_FILE), 128 * 1024))
            .transpose()
            .map_err(|error| ServeError::internal(error.to_string()))?
            .flatten()
            .map(|bytes| serde_json::from_slice::<Saved>(&bytes))
            .transpose()
            .map_err(|error| ServeError::internal(error.to_string()))?
            .unwrap_or_else(|| Saved {
                folder: files.cwd.clone(),
                selected: None,
                hidden: false,
                filter: String::new(),
            });
        let (folder, selected) = (saved.folder.clone(), saved.selected.clone());
        let state = Arc::new(BrowserState {
            rows: Mutex::new(Listing::new(saved)),
            request: Mutex::default(),
            pending: Condvar::new(),
            generation: AtomicU64::default(),
            screen: Mutex::default(),
            clipboard: Mutex::default(),
            handle: starting.handle,
        });
        let reader = Arc::clone(&state);
        std::thread::Builder::new()
            .name("paneflow-files-browser".into())
            .spawn(move || reader.read_folders())
            .map_err(|error| ServeError::internal(error.to_string()))?;
        state.schedule(folder, selected);
        Ok(Self { files, state })
    }

    fn path(&self, args: &Map<String, Value>) -> Result<PathBuf, ServeError> {
        let rows = lock(&self.state.rows);
        match args.get("path").and_then(Value::as_str) {
            Some(path) => {
                paneflow_files::resolve(&rows.saved.folder, &self.files.home, path).map_err(refused)
            }
            None => rows
                .path()
                .ok_or_else(|| ServeError::invalid_params("select a file or folder first")),
        }
    }

    fn navigate(&self, path: PathBuf, selected: Option<OsString>) {
        self.state.schedule(path, selected);
    }

    fn selected(&self) -> Result<Value, ServeError> {
        let rows = lock(&self.state.rows);
        let Some(entry) = rows.selected.and_then(|selected| rows.at(selected)) else {
            return Ok(json!({}));
        };
        let path = rows.saved.folder.join(&entry.name);
        if path.to_str().is_none() {
            return Err(ServeError::invalid_params(
                "the selected path is not valid UTF-8",
            ));
        }
        Ok(json!({"items": [entry.selection(&path)]}))
    }
    fn shortcuts(&self) -> Value {
        json!({"actions": ACTIONS.iter().map(|(name, key, title)| {
            json!({"name": name, "keys": [key], "title": title})
        }).collect::<Vec<_>>()})
    }

    fn drag(&self, at: DragCell) -> Result<Dragged, ServeError> {
        let (path, name, kind) = {
            let rows = lock(&self.state.rows);
            let Some(entry) = entry_at(&rows, at).and_then(|index| rows.at(index)) else {
                return Ok(Dragged::default());
            };
            if !matches!(entry.kind, FileKind::File | FileKind::Folder) {
                return Err(ServeError::invalid_params(
                    "Drag a regular file or a folder.",
                ));
            }
            let name = entry
                .name
                .to_str()
                .ok_or_else(|| ServeError::invalid_params("The file name is not valid UTF-8."))?;
            (
                rows.saved.folder.join(&entry.name),
                name.to_owned(),
                entry.kind,
            )
        };
        let absolute = path
            .to_str()
            .ok_or_else(|| ServeError::invalid_params("The selected path is not valid UTF-8."))?;
        let reference = format!("{DOWNLOAD}{}", uuid::Uuid::new_v4());
        let download = self.files.download_entry(path.clone(), reference.clone())?;
        let folder = kind == FileKind::Folder;
        let mime = if folder {
            Some("inode/directory")
        } else {
            mime_guess::from_path(&path).first_raw()
        };
        Ok(Dragged {
            items: vec![DragItem {
                kind: if folder { "directory" } else { "file" }.into(),
                name: Some(name),
                mime: mime.map(str::to_owned),
                size: Some(download.size),
                path: Some(absolute.into()),
                data: None,
                reference: Some(reference),
            }],
        })
    }

    fn drop_items(&self, args: Map<String, Value>) -> Result<Value, ServeError> {
        let folder = lock(&self.state.rows).saved.folder.clone();
        let items = args
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| ServeError::invalid_params("items must name files or folders"))?;
        let dropped = self.files.take_drop(items, &folder)?;
        let selection = {
            let rows = lock(&self.state.rows);
            (rows.saved.folder == folder).then(|| rows.saved.selected.clone())
        };
        if let Some(selected) = selection {
            self.navigate(folder, selected);
        }
        crate::server::to_value(dropped)
    }

    fn action(&self, name: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        match name {
            "selected" => return self.selected(),
            "drag" => {
                let DragParams { at } = serde_json::from_value(Value::Object(args))
                    .map_err(|error| ServeError::invalid_params(error.to_string()))?;
                return crate::server::to_value(self.drag(at)?);
            }
            "drop" => return self.drop_items(args),
            "shortcuts" => return Ok(self.shortcuts()),
            "cancel_read" => self.state.cancel(),
            "go_home" => self.navigate(self.files.home.clone(), None),
            "go_to" => self.navigate(self.path(&args)?, None),
            "go_parent" => {
                let folder = lock(&self.state.rows).saved.folder.clone();
                if let Some(parent) = folder.parent() {
                    self.navigate(
                        parent.to_owned(),
                        folder.file_name().map(OsStr::to_os_string),
                    );
                }
            }
            "reload" => {
                let (folder, selected) = {
                    let rows = lock(&self.state.rows);
                    (rows.saved.folder.clone(), rows.saved.selected.clone())
                };
                self.navigate(folder, selected);
            }
            "copy_folder_path" => {
                let folder = lock(&self.state.rows).saved.folder.clone();
                self.state.copy(&folder);
            }
            "copy_path" => self.state.copy(&self.path(&args)?),
            "open_entry" | "enter_folder" => self.state.queue(FileJob::Open {
                path: self.path(&args)?,
                folders_only: name == "enter_folder",
            })?,
            "rename" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
                paneflow_files::check_name(name).map_err(refused)?;
                self.state.queue(FileJob::Rename {
                    path: self.path(&args)?,
                    name: name.into(),
                })?;
            }
            "close" => self.state.handle.end(),
            action => {
                let mut rows = lock(&self.state.rows);
                let page = isize::try_from(rows.page).unwrap_or(isize::MAX);
                match action {
                    "select_next" => rows.step(1),
                    "select_previous" => rows.step(-1),
                    "page_down" => rows.step(page),
                    "page_up" => rows.step(-page),
                    "select_first" => rows.pick(0),
                    "select_last" => rows.pick(usize::MAX),
                    "toggle_hidden" => {
                        rows.saved.hidden = !rows.saved.hidden;
                        rows.refilter();
                    }
                    "filter" | "clear_filter" => {
                        rows.saved.filter = args
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .into();
                        rows.refilter();
                    }
                    _ => return Err(ServeError::method_not_found(action)),
                }
            }
        }
        self.state.changed();
        Ok(json!({}))
    }
}

impl RunningSurface for Browser {
    fn call(&self, method: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        match method {
            "upload_begin" | "download_begin" | "list" | "create" | "trash" => Service {
                cwd: lock(&self.state.rows).saved.folder.clone(),
                ..self.files.clone()
            }
            .call(method, args),
            _ => self.action(method, args),
        }
    }

    fn stream(&self, stream: SurfaceStream) {
        let drop = stream
            .reference
            .starts_with(paneflow_api::methods::terminal_files::DROP);
        self.files.stream(stream);
        if drop {
            let _ = self.action("reload", Map::new());
        }
    }

    fn draw(&self, screen: Screen) -> Result<(), String> {
        *lock(&self.state.screen) = Some(screen.handle());
        let result = canvas::run(
            &screen,
            &mut View {
                browser: self,
                screen: &screen,
                prompt: None,
                help: false,
                announced: None,
                last_click: None,
            },
        );
        *lock(&self.state.screen) = None;
        result
    }

    fn save(&self, folder: &Folder) -> Result<bool, ServeError> {
        let bytes = serde_json::to_vec(&lock(&self.state.rows).saved)
            .map_err(|error| ServeError::internal(error.to_string()))?;
        folder
            .new_private_file_holding(OsStr::new(STATE_FILE), &bytes)
            .map_err(|error| ServeError::internal(error.to_string()))?;
        Ok(true)
    }

    fn stop(&self) {
        lock(&self.state.request).done = true;
        self.state.generation.fetch_add(1, Ordering::AcqRel);
        self.state.pending.notify_one();
        self.files.stop();
    }
}

struct View<'a> {
    browser: &'a Browser,
    screen: &'a Screen,
    prompt: Option<(&'static str, String)>,
    help: bool,
    announced: Option<PathBuf>,
    last_click: Option<(PathBuf, Instant)>,
}

impl View<'_> {
    fn action(&self, action: &str, args: Map<String, Value>) {
        if let Err(error) = self.browser.action(action, args) {
            self.browser.state.fail(&error.message);
        }
    }

    fn key(&mut self, key: Key, mods: Modifiers) {
        if let Some((action, text)) = &mut self.prompt {
            match key {
                Key::Escape => self.prompt = None,
                Key::Enter => {
                    let (action, text) = (*action, std::mem::take(text));
                    self.prompt = None;
                    let argument = match action {
                        "filter" => "text",
                        "rename" => "name",
                        _ => "path",
                    };
                    self.action(
                        action,
                        Map::from_iter([(argument.into(), Value::String(text))]),
                    );
                }
                Key::Backspace => {
                    text.pop();
                }
                Key::Character(ch)
                    if !ch.is_control()
                        && !mods.contains(Modifiers::CONTROL)
                        && !mods.contains(Modifiers::ALT) =>
                {
                    text.push(ch)
                }
                _ => {}
            }
            return;
        }
        self.help = false;
        let action = match key {
            Key::Down | Key::Character('j') => "select_next",
            Key::Up | Key::Character('k') => "select_previous",
            Key::PageDown => "page_down",
            Key::PageUp => "page_up",
            Key::Home | Key::Character('g') => "select_first",
            Key::End | Key::Character('G') => "select_last",
            Key::Enter => "open_entry",
            Key::Right | Key::Character('l') => "enter_folder",
            Key::Left | Key::Backspace | Key::Character('h') => "go_parent",
            Key::Character('~') => "go_home",
            Key::Character('.') => "toggle_hidden",
            Key::Character('r') => "reload",
            Key::Character('y') => "copy_path",
            Key::Character('Y') => "copy_folder_path",
            Key::Character('q') => "close",
            Key::Escape if lock(&self.browser.state.rows).loading => "cancel_read",
            Key::Escape => "clear_filter",
            Key::Character('/') => {
                self.prompt = Some(("filter", String::new()));
                return;
            }
            Key::Character(':') => {
                self.prompt = Some(("go_to", String::new()));
                return;
            }
            Key::Function(2) => {
                let rows = lock(&self.browser.state.rows);
                if let Some(entry) = rows.selected.and_then(|selected| rows.at(selected)) {
                    self.prompt = Some(("rename", entry.name.to_string_lossy().into_owned()));
                }
                return;
            }
            Key::Character('?') => {
                self.help = true;
                return;
            }
            _ => return,
        };
        self.action(action, Map::new());
    }
}

impl Drawing for View<'_> {
    fn title(&self) -> String {
        lock(&self.browser.state.rows)
            .saved
            .folder
            .file_name()
            .map_or_else(
                || "Files".into(),
                |name| name.to_string_lossy().into_owned(),
            )
    }

    fn draw(&mut self, page: &mut Page<'_>) {
        let state = &self.browser.state;
        let mut rows = lock(&state.rows);
        let area = page.area();
        let body = area.height.saturating_sub(HEADER + 1);
        rows.page = usize::from(body.max(1));
        rows.drawn_width = area.width;
        rows.drawn_entries = if self.help { 0 } else { body };
        if let Some(index) = rows.selected {
            rows.pick(index);
        }
        let status = match (&self.prompt, &rows.error, rows.loading) {
            (Some((action, text)), _, _) => format!("{action}: {text}"),
            (_, Some(reason), _) => reason.clone(),
            (_, _, true) => "Reading folder…".into(),
            _ if rows.count() == 1 => "1 entry  ·  ? Shortcuts".into(),
            _ => format!("{} entries  ·  ? Shortcuts", rows.count()),
        };
        if self.announced.as_ref() != Some(&rows.saved.folder) && rows.error.is_none() {
            self.announced = Some(rows.saved.folder.clone());
            let shown = paneflow_files::shown(&rows.saved.folder);
            let _ = self.screen.directory(Path::new(&shown));
        }
        let paint = |page: &mut Page<'_>, row, text: &str, style| {
            if row < area.height {
                let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
                page.buffer()
                    .set_stringn(0, row, text, usize::from(area.width), style);
            }
        };
        paint(
            page,
            0,
            &paneflow_files::shown(&rows.saved.folder),
            Style::new().add_modifier(Modifier::BOLD),
        );
        if !rows.saved.filter.is_empty() {
            paint(
                page,
                1,
                &format!("Filter: {}", rows.saved.filter),
                Style::new(),
            );
        }
        if self.help {
            for (row, (_, key, title)) in
                (HEADER..area.height.saturating_sub(1)).zip(ACTIONS.iter())
            {
                paint(page, row, &format!("{key:>10}   {title}"), Style::new());
            }
        } else {
            for row in 0..body {
                let index = rows.offset + usize::from(row);
                let Some(entry) = rows.at(index) else {
                    break;
                };
                let prefix = if entry.folder() { "▸ " } else { "  " };
                let style = if rows.selected == Some(index) {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new()
                };
                paint(
                    page,
                    row + HEADER,
                    &format!("{prefix}{}", entry.label()),
                    style,
                );
            }
        }
        paint(page, area.height.saturating_sub(1), &status, Style::new());
    }

    fn event(&mut self, event: Event) -> Flow {
        match event {
            Event::Input(Input::Key(key, mods)) => self.key(key, mods),
            Event::Input(Input::Paste(text)) => {
                if let Some((_, input)) = &mut self.prompt {
                    input.extend(text.chars().filter(|ch| !ch.is_control()).take(32768));
                }
            }
            Event::Input(Input::Pointer(pointer)) if !self.help => {
                let mut rows = lock(&self.browser.state.rows);
                let mut clicked = None;
                match pointer.action {
                    PointerAction::Press(MouseButton::Left) if pointer.row >= HEADER => {
                        if let Some(index) = entry_at(
                            &rows,
                            DragCell {
                                row: pointer.row,
                                column: pointer.column,
                            },
                        ) {
                            rows.pick(index);
                            clicked = rows.path();
                        }
                    }
                    PointerAction::Wheel { lines, .. } => rows.step(isize::from(lines)),
                    _ => return Flow::Ignore,
                }
                drop(rows);
                if let Some(path) = clicked {
                    let now = Instant::now();
                    let double = self.last_click.take().is_some_and(|(earlier, at)| {
                        earlier == path && now.duration_since(at) <= Duration::from_millis(500)
                    });
                    if double {
                        if let Err(error) = self.browser.state.queue(FileJob::Open {
                            path,
                            folders_only: false,
                        }) {
                            self.browser.state.fail(&error.message);
                        }
                    } else {
                        self.last_click = Some((path, now));
                    }
                }
                self.browser.state.changed();
            }
            _ => {}
        }
        if let Some(text) = lock(&self.browser.state.clipboard).take() {
            let encoded = paneflow_host::protocol::encode_data(text.as_bytes());
            let _ = self
                .screen
                .write(format!("\x1b]52;c;{encoded}\x07").as_bytes());
        }
        Flow::Draw
    }
}

fn entry_at(rows: &Listing, cell: DragCell) -> Option<usize> {
    let within = cell.row.checked_sub(HEADER)?;
    let index = rows.offset + usize::from(within);
    (within < rows.drawn_entries && cell.column < rows.drawn_width && rows.at(index).is_some())
        .then_some(index)
}
