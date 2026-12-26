use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

use paneflow_api::methods::surface::SplitDirection;
use paneflow_api::methods::surface_type::{
    MAX_OPEN_ITEMS, OpenItem, OpenKind, OpenParams, OpenRank, Opened, SurfaceVariant,
};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_host::worker_lane::ERR_NOT_FOUND;
use paneflow_layout::{
    Direction, Edge, NewPane, NewSurface, Op, SlotId, State, SurfaceId, WorkspaceId,
};
use paneflow_wire::OrderHold;
use serde_json::{Map, Value, json};

use super::{Registered, SurfaceCaller, SurfaceOrigin, methods};
use crate::layout_authority::ConnectionId;
use crate::registry::{Call, ServeError};
use crate::server::{Worker, to_value};
use crate::structural::{anchor_slot, apply};

pub(crate) fn open(worker: &Arc<Worker>, call: Call<'_, OpenParams>) -> Result<Value, ServeError> {
    call.authority
        .refuse_in_sandbox("opening a file in a surface")?;
    let caller = methods::caller(worker, &call);
    let connection = caller
        .as_ref()
        .and_then(|caller| caller.client_id.as_ref())
        .map(|_| call.connection);
    open_items(worker, call.params, caller, connection)
}

pub(super) fn from_surface(
    worker: &Arc<Worker>,
    surface: u64,
    path: &Path,
) -> Result<Value, ServeError> {
    open_items(
        worker,
        OpenParams {
            items: vec![OpenItem {
                path: Some(paneflow_files::shown(path)),
                ..OpenItem::default()
            }],
            index: 0,
            surface_id: Some(surface),
            workspace_id: None,
            with: None,
            direction: None,
            idempotency_key: None,
        },
        None,
        None,
    )
}

#[derive(Clone, Copy)]
struct Anchor {
    workspace: WorkspaceId,
    surface: SurfaceId,
}

impl Anchor {
    fn find(state: &State, params: &OpenParams) -> Result<Self, ServeError> {
        let (workspace, slot) = if params.surface_id.is_none()
            && let Some(id) = params.workspace_id
        {
            let workspace = state
                .workspace(WorkspaceId(id))
                .ok_or_else(|| missing(format!("workspace {id} not found")))?;
            let slot = workspace
                .active_tab()
                .and_then(|tab| tab.slot_with_the_focus());
            (workspace.id, slot)
        } else {
            let (index, _, slot) = anchor_slot(state, params.surface_id)?;
            (state.workspaces[index].id, slot)
        };
        if params.workspace_id.is_some_and(|id| id != workspace.get()) {
            return Err(ServeError::invalid_params(
                "the opener is in another workspace",
            ));
        }
        let surface = params
            .surface_id
            .or_else(|| {
                state
                    .slot(slot?)
                    .and_then(|pane| pane.active_surface())
                    .map(|surface| surface.id.get())
            })
            .ok_or_else(|| {
                ServeError::invalid_params("there is no pane to open the file beside")
            })?;
        Ok(Self {
            workspace,
            surface: SurfaceId(surface),
        })
    }

    fn slot(self, state: &State) -> Result<SlotId, ServeError> {
        state
            .find_surface(self.surface)
            .filter(|shown| shown.workspace == self.workspace)
            .map(|shown| shown.slot)
            .ok_or_else(|| missing("the opener is no longer in this workspace".into()))
    }

    fn direction(self, worker: &Worker, state: &State) -> SplitDirection {
        let size = state.surface(self.surface).and_then(|surface| {
            worker
                .core
                .host()
                .terminal_size(surface.session()?, None)
                .ok()
        });
        match size {
            Some(size)
                if u64::from(size.cols) * u64::from(size.cell.width)
                    <= u64::from(size.rows) * u64::from(size.cell.height) =>
            {
                SplitDirection::Horizontal
            }
            _ => SplitDirection::Vertical,
        }
    }
}

fn missing(message: String) -> ServeError {
    ServeError {
        code: ERR_NOT_FOUND,
        message,
        data: None,
    }
}

fn inspect(item: &mut OpenItem) -> Result<String, ServeError> {
    let path = item
        .path
        .as_deref()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| ServeError::invalid_params("the selected item needs an absolute path"))?;
    let _local =
        paneflow_git::shares::refuse_indirect_shares(path).map_err(ServeError::invalid_params)?;
    let failed = |error: io::Error| {
        let message = format!("cannot open {}: {error}", path.display());
        if error.kind() == io::ErrorKind::NotFound {
            missing(message)
        } else {
            ServeError::invalid_params(message)
        }
    };
    let metadata = std::fs::metadata(path).map_err(failed)?;
    let (kind, mime) = if metadata.is_dir() {
        std::fs::read_dir(path).map_err(failed)?;
        (OpenKind::Directory, "inode/directory".into())
    } else if metadata.is_file() {
        let (file, metadata) = paneflow_home::open_regular_for_reading(path).map_err(failed)?;
        let mut sample = Vec::new();
        file.take(512).read_to_end(&mut sample).map_err(failed)?;
        item.size = Some(metadata.len());
        (
            OpenKind::File,
            file_type(path, &sample, item.mime.as_deref()),
        )
    } else {
        return Err(ServeError::invalid_params(
            "the selected item is not a regular file or directory",
        ));
    };
    if item.kind.is_some_and(|asked| asked != kind) {
        return Err(ServeError::invalid_params(
            "the selected item's kind does not match the path",
        ));
    }
    item.kind = Some(kind);
    item.name = item
        .name
        .take()
        .or_else(|| path.file_name()?.to_str().map(str::to_owned));
    item.mime = Some(mime.clone());
    Ok(mime)
}

fn file_type(path: &Path, sample: &[u8], hint: Option<&str>) -> String {
    for (signature, mime) in [
        (b"\x89PNG\r\n\x1a\n".as_slice(), "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"%PDF-", "application/pdf"),
    ] {
        if sample.starts_with(signature) {
            return mime.into();
        }
    }
    if sample.starts_with(b"RIFF") && sample.get(8..12) == Some(b"WEBP") {
        return "image/webp".into();
    }
    if let Some(ext) = path.extension().and_then(|ext| ext.to_str())
        && (ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
    {
        return "text/markdown".into();
    }
    if let Some(mime) = mime_guess::from_path(path).first_raw() {
        return mime.into();
    }
    if !sample
        .iter()
        .any(|byte| matches!(byte, 0..=8 | 11 | 14..=31 | 127))
        && std::str::from_utf8(sample)
            .err()
            .is_none_or(|error| error.error_len().is_none())
    {
        return "text/plain".into();
    }
    hint.filter(|mime| media_parts(mime).is_some() && !mime.contains('*'))
        .map_or_else(
            || "application/octet-stream".into(),
            str::to_ascii_lowercase,
        )
}

fn media_parts(mime: &str) -> Option<(&str, &str)> {
    let (category, subtype) = mime.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.' | b'_' | b'*')
            })
    };
    (valid(category) && valid(subtype)).then_some((category, subtype))
}

fn specificity(claim: &str, mime: &str, extension: &str) -> Option<u8> {
    let claim = claim.trim();
    if claim == "*/*" || claim == "*" {
        return Some(0);
    }
    if claim.eq_ignore_ascii_case(mime) {
        return Some(5);
    }
    if !extension.is_empty() && claim.eq_ignore_ascii_case(extension) {
        return Some(4);
    }
    if claim.eq_ignore_ascii_case("application/octet-stream") && mime != "inode/directory" {
        return Some(1);
    }
    let (category, subtype) = media_parts(claim)?;
    let (actual, _) = media_parts(mime)?;
    if !category.eq_ignore_ascii_case(actual) {
        return None;
    }
    if subtype == "*" {
        Some(2)
    } else if category.eq_ignore_ascii_case("text") && subtype.eq_ignore_ascii_case("plain") {
        Some(3)
    } else {
        None
    }
}

struct Candidate {
    registered: Arc<Registered>,
    variant: SurfaceVariant,
    many: bool,
    score: (Option<u8>, Option<(u8, bool)>),
}

fn candidates(
    worker: &Worker,
    forced: Option<&str>,
    mime: &str,
    extension: &str,
) -> Vec<Candidate> {
    let preferences = worker.config.file_open_handlers();
    let registry = worker.surfaces.types().registered.clone();
    let mut candidates = Vec::new();
    for registered in registry.iter().filter(|known| !known.described.process) {
        for variant in &registered.described.variants {
            if forced.is_some_and(|forced| forced != variant.variant) {
                continue;
            }
            let claim = variant
                .open
                .iter()
                .filter_map(|claim| {
                    let score = claim
                        .types
                        .iter()
                        .filter_map(|kind| specificity(kind, mime, extension))
                        .max()?;
                    Some(((score, claim.rank == OpenRank::Default), claim.many))
                })
                .max();
            let preference = preferences
                .iter()
                .filter_map(|(kind, name)| {
                    (name.as_str() == Some(&variant.variant))
                        .then(|| specificity(kind, mime, ""))
                        .flatten()
                })
                .max();
            if forced.is_none() && claim.is_none() && preference.is_none() {
                continue;
            }
            candidates.push(Candidate {
                registered: Arc::clone(registered),
                variant: variant.clone(),
                many: claim.is_some_and(|(_, many)| many),
                score: (preference, claim.map(|(score, _)| score)),
            });
        }
    }
    candidates.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.variant.variant.cmp(&right.variant.variant))
    });
    candidates
}

struct Pending<'a> {
    worker: &'a Worker,
    surface: SurfaceId,
    placed: bool,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.placed {
            self.worker.surfaces.forget(self.surface.get());
        }
    }
}

impl Candidate {
    fn is_current(&self, worker: &Worker) -> bool {
        worker
            .surfaces
            .get(&self.registered.described.name)
            .is_some_and(|known| Arc::ptr_eq(&known, &self.registered))
    }

    fn start<'a>(
        &self,
        worker: &'a Arc<Worker>,
        workspace: WorkspaceId,
        params: &OpenParams,
        caller: Option<SurfaceCaller>,
    ) -> Result<Option<(Pending<'a>, SurfaceDefinition)>, ServeError> {
        if !self.is_current(worker) {
            return Ok(None);
        }
        let kind = &self.registered;
        kind.check_available()?;
        let schema = self.variant.options_schema.as_ref();
        let mut options = Map::new();
        let takes_path = schema
            .and_then(|schema| schema.pointer("/properties/path"))
            .is_some();
        if takes_path {
            options.insert("path".into(), json!(params.items[params.index].path));
        }
        let method = kind.described.api.methods.get("open");
        if !takes_path && method.is_none() {
            return Ok(None);
        }
        methods::check(schema, &options, "options")?;
        let definition = kind.driver.define(&self.variant, options)?;
        let surface = SurfaceId(worker.layout.reserve_id());
        let pending = Pending {
            worker,
            surface,
            placed: false,
        };
        worker.start_before_placing(
            kind,
            surface.get(),
            SurfaceOrigin {
                workspace: Some(workspace.get()),
                caller: caller.clone(),
            },
            definition.clone(),
        )?;
        if let Some(method) = method {
            let (items, index) = if self.many {
                (&params.items[..], params.index)
            } else {
                (&params.items[params.index..=params.index], 0)
            };
            let mut items = to_value(items)?;
            if let Some(items) = items.as_array_mut() {
                for item in items {
                    if let Some(fields) = item.as_object_mut() {
                        fields.remove("host_id");
                    }
                }
            }
            let args = Map::from_iter([("items".into(), items), ("index".into(), json!(index))]);
            methods::check(Some(&method.input_schema), &args, "open arguments")?;
            let result = worker
                .surfaces
                .ready(surface.get(), &kind.described.name)?
                .call("open".into(), args, caller)?;
            if result["declined"].as_bool() == Some(true) {
                return Ok(None);
            }
        }
        Ok(Some((pending, definition)))
    }
}

fn open_items(
    worker: &Arc<Worker>,
    mut params: OpenParams,
    caller: Option<SurfaceCaller>,
    connection: Option<ConnectionId>,
) -> Result<Value, ServeError> {
    if params.items.len() > MAX_OPEN_ITEMS || params.index >= params.items.len() {
        return Err(ServeError::invalid_params(format!(
            "give 1 to {MAX_OPEN_ITEMS} items and an index inside the list"
        )));
    }
    if params.items.iter().any(|item| {
        item.host_id
            .as_deref()
            .is_some_and(|host| Some(host) != paneflow_host::machine::host_id())
    }) {
        return Err(ServeError::invalid_params(
            "files to open must be on this server",
        ));
    }
    let anchor = Anchor::find(&worker.layout.current_state(), &params)?;
    if let Some(order) = OrderHold::current() {
        order.release();
    }
    paneflow_wire::step_aside();
    for item in &params.items {
        if let Some(name) = &item.name {
            paneflow_files::check_name(name)
                .map_err(|error| ServeError::invalid_params(error.message))?;
        }
    }
    let mime = inspect(&mut params.items[params.index])?;
    let extension = params.items[params.index]
        .path
        .as_deref()
        .and_then(|path| {
            let path = Path::new(path);
            if mime_guess::from_path(path)
                .first_raw()
                .is_some_and(|from_name| from_name != mime)
            {
                return None;
            }
            path.extension()?.to_str()
        })
        .unwrap_or_default();
    let choices = candidates(worker, params.with.as_deref(), &mime, extension);
    if choices.is_empty()
        && let Some(asked) = &params.with
    {
        return Err(missing(format!("there is no file opener named {asked}")));
    }
    let mut error = None;
    for choice in choices {
        let (mut pending, definition) =
            match choice.start(worker, anchor.workspace, &params, caller.clone()) {
                Ok(Some(accepted)) => accepted,
                Ok(None) => continue,
                Err(refused) => {
                    error.get_or_insert(refused);
                    continue;
                }
            };
        if connection.is_some_and(|connection| worker.client_of(connection).is_none()) {
            return Err(ServeError::invalid_params(
                "the caller disconnected before the file was opened",
            ));
        }
        if !choice.is_current(worker) {
            continue;
        }
        let state = worker.layout.current_state();
        let target = anchor.slot(&state)?;
        let direction = match params
            .direction
            .unwrap_or_else(|| anchor.direction(worker, &state))
        {
            SplitDirection::Horizontal => Direction::Horizontal,
            SplitDirection::Vertical => Direction::Vertical,
        };
        apply(
            worker,
            Op::Split {
                target,
                direction,
                edge: Edge::After,
                pane: NewPane {
                    id: SlotId(worker.layout.reserve_id()),
                    surfaces: vec![NewSurface {
                        id: pending.surface,
                        definition,
                    }],
                    active: 0,
                }
                .into(),
                ratio: None,
                focus: true,
            },
        )?;
        pending.placed = true;
        return to_value(Opened {
            surface_id: pending.surface.get(),
            variant: choice.variant.variant,
            mime,
            revision: worker.layout.view_revision(anchor.workspace),
        });
    }
    Err(error.unwrap_or_else(|| {
        ServeError::invalid_params(format!("no surface accepted the {mime} item"))
    }))
}
