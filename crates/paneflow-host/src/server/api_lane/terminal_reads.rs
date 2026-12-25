use paneflow_api::methods::terminal::{
    Area, Blob, BlobReadParams, CellPixels, DEFAULT_CHUNK_BYTES, DesiredSize, FormatParams,
    FormattedScreen, MAX_CHUNK_BYTES, Mode, Position, ScreenFormat, ShownScreen, Space,
    TerminalModes, TerminalSize, VtExtra,
};
use paneflow_terminal_ghostty as ghostty;

use super::ownership::{host_error, invalid};
use super::*;
use crate::host::HostError;
use crate::runtime::{RuntimeError, ScreenRequest};

const MIN_CHUNK_BYTES: usize = 6;

pub(super) const METHODS: &[&str] = &[
    "terminal.format",
    "terminal.blob_read",
    "terminal.modes",
    "terminal.input_mode",
    "terminal.size",
    "terminal.title",
    "terminal.cwd",
    "terminal.process",
];

impl HostApi {
    pub(super) fn terminal_named_by(
        &self,
        call: &Call<'_, Caller>,
        params: &mut Value,
    ) -> Result<(SessionId, Option<SessionGeneration>), ApiError> {
        let (requested, session) = self.named_terminal(call.client_id, call.method, params);
        authorize_request(
            &self.host,
            &call.principal.principal,
            &Value::Null,
            call.method,
            params,
        )
        .map_err(|envelope| api_error(&envelope))?;
        let requested = requested?;
        let session = session?;
        if requested.is_some() && requested != ownership::terminal_address(&self.host, &session) {
            return Err(ownership::no_such_terminal());
        }
        let generation = super::super::param_generation(params)
            .map_err(|error| api_error(&error_to_envelope(&Value::Null, error)))?;
        Ok((session, generation))
    }

    pub(super) fn read_terminal(
        &self,
        call: &Call<'_, Caller>,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let (session, generation) = self.terminal_named_by(call, &mut params)?;
        let host = &self.host;
        let session = &session;
        match call.method {
            "terminal.format" => {
                let asked: FormatParams = serde_json::from_value(params).map_err(invalid)?;
                let max_bytes = chunk_limit(asked.max_bytes)?;
                let content = host
                    .format_screen(session, generation, screen_request(&asked)?)
                    .map_err(format_error)?;
                let reader = self.caller_key(call.principal);
                answer(self.first_part(&reader, session, content, max_bytes)?)
            }
            "terminal.blob_read" => {
                let asked: BlobReadParams = serde_json::from_value(params).map_err(invalid)?;
                let reader = self.caller_key(call.principal);
                answer(self.next_part(call.client_id, &reader, session, &asked)?)
            }
            "terminal.modes" => {
                let read = host.screen_modes(session, generation).map_err(host_error)?;
                answer(TerminalModes {
                    screen: if read.alternate_screen {
                        ShownScreen::Alternate
                    } else {
                        ShownScreen::Primary
                    },
                    modes: read.modes.into_iter().map(mode).collect(),
                })
            }
            "terminal.input_mode" => {
                answer(host.input_mode(session, generation).map_err(host_error)?)
            }
            "terminal.size" => answer(self.size_of_terminal(session, generation)?),
            "terminal.title" => answer(
                host.terminal_title(session, generation)
                    .map_err(host_error)?,
            ),
            "terminal.cwd" => answer(host.terminal_cwd(session, generation).map_err(host_error)?),
            "terminal.process" => answer(
                host.terminal_process(session, generation)
                    .map_err(host_error)?,
            ),
            method => Err(ApiError::new(
                ErrorCode::MethodNotFound,
                format!("method not found: {method}"),
            )),
        }
    }

    fn first_part(
        &self,
        reader: &str,
        session: &SessionId,
        content: String,
        max_bytes: Option<usize>,
    ) -> Result<FormattedScreen, ApiError> {
        let total = content.len() as u64;
        let shown = crate::kept_output::chunk(&content, 0, max_bytes.unwrap_or(MAX_CHUNK_BYTES));
        if shown.len() == content.len() {
            return Ok(FormattedScreen {
                content,
                id: None,
                total,
                eof: true,
            });
        }
        if max_bytes.is_none() {
            return Err(ApiError::new(
                ErrorCode::TooLarge,
                format!(
                    "the output is {total} bytes, more than one reply holds: give max_bytes and read the rest with terminal.blob_read"
                ),
            )
            .with_data(Some(serde_json::json!({"total": total}))));
        }
        let shown = shown.to_owned();
        let id = self
            .shared
            .kept_outputs
            .keep(reader, session, Arc::from(content));
        Ok(FormattedScreen {
            content: shown,
            id: Some(id),
            total,
            eof: false,
        })
    }

    fn next_part(
        &self,
        client: &str,
        reader: &str,
        session: &SessionId,
        asked: &BlobReadParams,
    ) -> Result<Blob, ApiError> {
        let max_bytes = chunk_limit(asked.max_bytes)?.unwrap_or(DEFAULT_CHUNK_BYTES);
        let kept = &self.shared.kept_outputs;
        let (id, content) = kept
            .read(reader, session, asked.id)
            .or_else(|| {
                asked.id?;
                kept.read(&selections::reader(client), session, asked.id)
            })
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    "the server no longer has this output, either because it expired or because newer ones replaced it: call terminal.format or select the text again",
                )
            })?;
        part_of(id, &content, asked.offset, max_bytes)
    }

    fn size_of_terminal(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<TerminalSize, ApiError> {
        let owners = self.shared.owners(&self.host);
        let size = self
            .host
            .terminal_size(session, generation)
            .map_err(host_error)?;
        let surface = owners.get(session);
        Ok(TerminalSize {
            cols: size.cols,
            rows: size.rows,
            cell: size.cell,
            owner: surface.and_then(ownership::Surface::owner),
            desired: surface.map(ownership::Surface::desired).unwrap_or_default(),
        })
    }
}

impl ownership::Surface {
    fn owner(&self) -> Option<String> {
        self.owner.clone()
    }

    fn desired(&self) -> Vec<DesiredSize> {
        self.sizes
            .iter()
            .rev()
            .filter(|remembered| remembered.by.connected)
            .map(|remembered| DesiredSize {
                client_id: remembered.by.client.clone(),
                cols: remembered.value.cols,
                rows: remembered.value.rows,
                cell: remembered.value.cell.map(|cell| CellPixels {
                    width: cell.width.into(),
                    height: cell.height.into(),
                }),
                updated_at_ms: remembered.updated_at_ms,
            })
            .collect()
    }
}

pub(super) fn part_of(
    id: u64,
    content: &str,
    offset: Option<u64>,
    max_bytes: usize,
) -> Result<Blob, ApiError> {
    let start = usize::try_from(offset.unwrap_or(0))
        .ok()
        .filter(|start| content.is_char_boundary(*start))
        .ok_or_else(|| {
            invalid(format!(
                "offset must be the start of a character, from 0 to {}",
                content.len()
            ))
        })?;
    let data = crate::kept_output::chunk(content, start, max_bytes).to_owned();
    Ok(Blob {
        id,
        eof: start + data.len() == content.len(),
        total: content.len() as u64,
        data,
    })
}

pub(super) fn answer(value: impl serde::Serialize) -> Result<Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
}

pub(super) fn chunk_limit(max_bytes: Option<u64>) -> Result<Option<usize>, ApiError> {
    max_bytes
        .map(|asked| {
            let limit = usize::try_from(asked).unwrap_or(usize::MAX);
            if limit < MIN_CHUNK_BYTES {
                return Err(invalid(format!(
                    "max_bytes must be at least {MIN_CHUNK_BYTES}"
                )));
            }
            Ok(limit.min(MAX_CHUNK_BYTES))
        })
        .transpose()
}

fn format_error(error: HostError) -> ApiError {
    match error {
        HostError::Runtime(RuntimeError::Area(error)) => invalid(error),
        HostError::Runtime(error @ RuntimeError::OutputTooLarge { bytes, limit }) => ApiError::new(
            ErrorCode::TooLarge,
            format!("{error}: ask for an area of it"),
        )
        .with_data(Some(serde_json::json!({"total": bytes, "limit": limit}))),
        error => host_error(error),
    }
}

fn screen_request(asked: &FormatParams) -> Result<ScreenRequest, ApiError> {
    let area = asked.area.map(area);
    if asked.replay == Some(true) {
        if asked.format.is_some()
            || asked.trim.is_some()
            || asked.unwrap.is_some()
            || asked.extra.is_some()
            || area.is_some()
        {
            return Err(invalid(
                "replay chooses the whole terminal as vt: it takes no format, area, trim, unwrap or extra",
            ));
        }
        return Ok(ScreenRequest {
            options: ghostty::FormatterOptions {
                emit: ghostty::FormatterFormat::Vt,
                unwrap: true,
                trim: false,
                extra: ghostty::TerminalExtra::all(),
            },
            area: None,
        });
    }
    let format = asked.format.unwrap_or_default();
    let extra = asked.extra.unwrap_or_default();
    if format != ScreenFormat::Vt && extra != VtExtra::default() {
        return Err(invalid("extra is only for the vt format"));
    }
    Ok(ScreenRequest {
        options: ghostty::FormatterOptions {
            emit: match format {
                ScreenFormat::Text => ghostty::FormatterFormat::Plain,
                ScreenFormat::Html => ghostty::FormatterFormat::Html,
                ScreenFormat::Vt => ghostty::FormatterFormat::Vt,
            },
            unwrap: asked.unwrap.unwrap_or(false),
            trim: asked.trim.unwrap_or(false),
            extra: ghostty::TerminalExtra {
                palette: extra.palette,
                modes: extra.modes,
                scrolling_region: extra.scrolling_region,
                tabstops: extra.tabstops,
                pwd: extra.pwd,
                keyboard: extra.keyboard,
                screen: ghostty::ScreenExtra {
                    cursor: extra.cursor,
                    style: extra.style,
                    hyperlink: extra.hyperlink,
                    protection: extra.protection,
                    kitty_keyboard: extra.kitty_keyboard,
                    charsets: extra.charsets,
                },
            },
        },
        area,
    })
}

fn area(area: Area) -> ghostty::FormatArea {
    ghostty::FormatArea {
        from: area.from.map(position),
        to: area.to.map(position),
        rectangle: area.rectangle,
    }
}

fn position(position: Position) -> ghostty::AreaPosition {
    match position {
        Position::Cursor(_) => ghostty::AreaPosition::Cursor,
        Position::Cell(cell) => ghostty::AreaPosition::Cell {
            space: match cell.space {
                Space::Active => ghostty::GridSpace::Active,
                Space::Screen => ghostty::GridSpace::Screen,
                Space::History => ghostty::GridSpace::History,
            },
            x: cell.x,
            y: cell.y,
        },
    }
}

fn mode(mode: ghostty::TerminalMode) -> Mode {
    Mode {
        name: mode.name.to_owned(),
        number: mode.number,
        ansi: mode.ansi,
        set: mode.set,
        default: mode.default,
    }
}
