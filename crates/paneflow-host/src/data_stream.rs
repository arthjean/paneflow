use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_config::schema::SessionId;
use paneflow_terminal_ghostty as ghostty;
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::data::inband;
use serde_json::{Value, json};

use crate::host::{APPEARANCE_PALETTE_LEN, CellSize, SessionAppearance};
use crate::runtime::{CONTINUATION_MAX_BYTES, engine_appearance};

pub const MAX_STREAM_SNAPSHOT_BYTES: usize = ghostty::MAX_SNAPSHOT_BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamMessage {
    Resize {
        cols: u16,
        rows: u16,
        cell: CellSize,
        owner: Option<String>,
    },
    Theme(SessionAppearance),
    Clear {
        rows_above_cursor: u16,
    },
    Reset,
    ChildExited {
        exit_code: Option<i64>,
    },
    Missed(MissedRequests),
    Facts(CurrentFacts),
    InputLost {
        number: u64,
    },
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissedRequests {
    pub notifications: Vec<MissedNotification>,
    pub last_copy: Option<MissedCopy>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissedNotification {
    pub number: u64,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissedCopy {
    pub number: u64,
    pub age_ms: u64,
    pub text: String,
}

impl MissedRequests {
    pub fn after(seen: u64, recent: &ghostty::RecentRequests) -> Self {
        let since = |number: u64| number.checked_sub(seen).filter(|number| *number > 0);
        Self {
            notifications: recent
                .notifications
                .iter()
                .filter_map(|asked| {
                    Some(MissedNotification {
                        number: since(asked.number)?,
                        title: asked.title.clone(),
                        body: asked.body.clone(),
                    })
                })
                .collect(),
            last_copy: recent.last_copy.as_ref().and_then(|asked| {
                Some(MissedCopy {
                    number: since(asked.number)?,
                    age_ms: age_ms(asked.asked_at),
                    text: asked.text.clone(),
                })
            }),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CurrentFacts {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub progress: Option<CurrentProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_inputs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_generation: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CurrentProgress {
    pub state: CurrentProgressState,
    pub percent: Option<u8>,
    pub age_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurrentProgressState {
    Set,
    Error,
    Indeterminate,
    Pause,
}

impl CurrentProgress {
    fn of(progress: &ghostty::ProgramProgress) -> Option<Self> {
        Some(Self {
            state: match progress.report.state {
                ghostty::ProgressState::Remove => return None,
                ghostty::ProgressState::Set => CurrentProgressState::Set,
                ghostty::ProgressState::Error => CurrentProgressState::Error,
                ghostty::ProgressState::Indeterminate => CurrentProgressState::Indeterminate,
                ghostty::ProgressState::Pause => CurrentProgressState::Pause,
            },
            percent: progress.report.percent,
            age_ms: age_ms(progress.reported_at),
        })
    }

    pub fn report(&self) -> ghostty::ProgressReport {
        ghostty::ProgressReport {
            state: match self.state {
                CurrentProgressState::Set => ghostty::ProgressState::Set,
                CurrentProgressState::Error => ghostty::ProgressState::Error,
                CurrentProgressState::Indeterminate => ghostty::ProgressState::Indeterminate,
                CurrentProgressState::Pause => ghostty::ProgressState::Pause,
            },
            percent: self.percent,
        }
    }
}

impl From<&ghostty::ProgramFacts> for CurrentFacts {
    fn from(facts: &ghostty::ProgramFacts) -> Self {
        Self {
            title: facts.title.clone(),
            cwd: facts.working_directory.clone(),
            progress: facts.progress.as_ref().and_then(CurrentProgress::of),
            lost_inputs: None,
            remote_generation: None,
        }
    }
}

fn age_ms(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

pub fn facts_message(facts: &CurrentFacts) -> Value {
    let mut message = json!({
        "type": "facts",
        "title": facts.title,
        "cwd": facts.cwd,
        "progress": facts.progress,
    });
    if let Some(lost) = facts.lost_inputs {
        message["lost_inputs"] = json!(lost);
    }
    if let Some(generation) = facts.remote_generation {
        message["remote_generation"] = json!(generation);
    }
    message
}

pub fn input_lost_message(number: u64) -> Value {
    json!({"type": "input_lost", "number": number})
}

pub fn missed_message(missed: &MissedRequests) -> Value {
    json!({
        "type": "missed",
        "notifications": missed.notifications,
        "last_copy": missed.last_copy,
    })
}

pub fn resize_message(cols: u16, rows: u16, cell: CellSize, owner: Option<&str>) -> Value {
    json!({
        "type": "resize",
        "cols": cols,
        "rows": rows,
        "cell_width_px": cell.width,
        "cell_height_px": cell.height,
        "owner": owner,
    })
}

fn hex([red, green, blue]: [u8; 3]) -> String {
    format!("{red:02x}{green:02x}{blue:02x}")
}

fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

fn rgb_of(color: ghostty::Rgb) -> [u8; 3] {
    [color.r, color.g, color.b]
}

pub fn theme_message(appearance: &SessionAppearance) -> Value {
    let built_in = ghostty::default_palette();
    let palette: Vec<String> = appearance
        .palette
        .iter()
        .enumerate()
        .filter(|(index, color)| {
            built_in
                .get(*index)
                .is_none_or(|default| rgb_of(*default) != **color)
        })
        .map(|(index, color)| format!("{index}={}", hex(*color)))
        .collect();
    json!({
        "type": "theme",
        "foreground": hex(appearance.foreground),
        "background": hex(appearance.background),
        "cursor": hex(appearance.cursor),
        "palette": palette,
        "scheme": if appearance.dark { "dark" } else { "light" },
    })
}

pub fn appearance_from_theme(message: &Value) -> SessionAppearance {
    let defaults = ghostty::TerminalAppearance::default();
    let color = |field: &str, fallback: ghostty::Rgb| {
        message[field]
            .as_str()
            .and_then(parse_hex)
            .unwrap_or_else(|| rgb_of(fallback))
    };
    let foreground = color("foreground", defaults.foreground);
    let background = color("background", defaults.background);
    let cursor = color("cursor", defaults.cursor);
    let mut palette: Vec<[u8; 3]> = ghostty::default_palette()
        .iter()
        .copied()
        .map(rgb_of)
        .collect();
    palette.resize(APPEARANCE_PALETTE_LEN, [0, 0, 0]);
    for entry in message["palette"].as_array().into_iter().flatten() {
        let Some((index, value)) = entry.as_str().and_then(|text| text.split_once('=')) else {
            continue;
        };
        if let (Ok(index), Some(value)) = (index.trim().parse::<usize>(), parse_hex(value.trim()))
            && let Some(slot) = palette.get_mut(index)
        {
            *slot = value;
        }
    }
    let dark = match message["scheme"].as_str() {
        Some("dark") => true,
        Some("light") => false,
        _ => {
            let [red, green, blue] = background;
            u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114 < 128_000
        }
    };
    SessionAppearance {
        foreground,
        background,
        cursor,
        palette,
        dark,
    }
}

fn dimension(value: &Value) -> Option<u16> {
    value.as_u64().and_then(|value| u16::try_from(value).ok())
}

pub fn parse_message(message: &Value) -> StreamMessage {
    match message["type"].as_str() {
        Some("resize") => match (dimension(&message["cols"]), dimension(&message["rows"])) {
            (Some(cols), Some(rows)) if cols > 0 && rows > 0 => StreamMessage::Resize {
                cols,
                rows,
                cell: CellSize {
                    width: dimension(&message["cell_width_px"]).unwrap_or(0),
                    height: dimension(&message["cell_height_px"]).unwrap_or(0),
                },
                owner: message["owner"].as_str().map(str::to_owned),
            },
            _ => StreamMessage::Unknown,
        },
        Some("theme") => StreamMessage::Theme(appearance_from_theme(message)),
        Some("clear") => StreamMessage::Clear {
            rows_above_cursor: dimension(&message["rows_above_cursor"]).unwrap_or(0),
        },
        Some("reset") => StreamMessage::Reset,
        Some("child_exited") => StreamMessage::ChildExited {
            exit_code: message["exit_code"].as_i64(),
        },
        Some("missed") => serde_json::from_value(message.clone())
            .map_or(StreamMessage::Unknown, StreamMessage::Missed),
        Some("facts") => serde_json::from_value(message.clone())
            .map_or(StreamMessage::Unknown, StreamMessage::Facts),
        Some("input_lost") => message["number"]
            .as_u64()
            .map_or(StreamMessage::Unknown, |number| StreamMessage::InputLost {
                number,
            }),
        _ => StreamMessage::Unknown,
    }
}

pub fn encode(nonce: u64, message: &Value) -> Vec<u8> {
    inband(nonce, message)
}

pub fn apply_message(
    terminal: &mut ghostty::DisplayTerminal,
    message: &StreamMessage,
    fallback_cell: CellSize,
) -> Result<(), String> {
    match message {
        StreamMessage::Resize {
            cols, rows, cell, ..
        } => {
            let width = if cell.width == 0 {
                fallback_cell.width
            } else {
                cell.width
            };
            let height = if cell.height == 0 {
                fallback_cell.height
            } else {
                cell.height
            };
            let size = ghostty::WindowSize::new(
                usize::from(*cols),
                usize::from(*rows),
                u32::from(width.max(1)),
                u32::from(height.max(1)),
            )
            .map_err(|error| error.to_string())?;
            terminal.resize(size).map_err(|error| error.to_string())
        }
        StreamMessage::Theme(appearance) => {
            let (colors, palette) =
                engine_appearance(appearance).map_err(|error| error.to_string())?;
            terminal
                .set_palette(&palette)
                .and_then(|()| terminal.set_appearance(colors))
                .map_err(|error| error.to_string())
        }
        StreamMessage::Clear { rows_above_cursor } => terminal
            .clear_history_keeping(*rows_above_cursor)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        StreamMessage::Reset => {
            terminal.reset();
            Ok(())
        }
        StreamMessage::ChildExited { .. }
        | StreamMessage::Missed(_)
        | StreamMessage::Facts(_)
        | StreamMessage::InputLost { .. }
        | StreamMessage::Unknown => Ok(()),
    }
}

pub fn split_snapshot<R>(mut read: R) -> io::Result<(Vec<u8>, Vec<u8>)>
where
    R: FnMut(&mut [u8]) -> io::Result<usize>,
{
    let mut handed = Vec::new();
    let length = ghostty::snapshot_length(|buffer: &mut [u8]| {
        if handed.len() > MAX_STREAM_SNAPSHOT_BYTES {
            return Err(io::Error::other(
                "the stream snapshot passes the size limit",
            ));
        }
        let count = read(buffer)?;
        handed.extend_from_slice(&buffer[..count]);
        Ok(count)
    })
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if length > handed.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the snapshot decoder reported more bytes than it read",
        ));
    }
    let rest = handed.split_off(length);
    Ok((handed, rest))
}

pub fn restore_snapshot(
    snapshot: &[u8],
    cell: CellSize,
    max_scrollback: usize,
    appearance: ghostty::TerminalAppearance,
) -> Result<ghostty::DisplayTerminal, String> {
    let mut decoder = ghostty::SnapshotDecoder::from_bytes(snapshot)
        .map_err(|error| format!("the stream snapshot could not be opened: {error}"))?;
    decoder
        .set_max_continuation_bytes(CONTINUATION_MAX_BYTES)
        .and_then(|()| decoder.set_retain_continuation(true))
        .and_then(|()| decoder.set_compress_history(true))
        .and_then(|()| decoder.set_image_limits(ghostty::ImageLimits::SHARED))
        .map_err(|error| format!("the stream snapshot decoder could not be set up: {error}"))?;
    decoder
        .decode(ghostty::SnapshotRestore {
            cell_width: u32::from(cell.width.max(1)),
            cell_height: u32::from(cell.height.max(1)),
            max_scrollback: Some(max_scrollback),
            appearance,
        })
        .map_err(|error| format!("the stream snapshot could not be decoded: {error}"))?;
    decoder
        .into_terminal()
        .ok_or_else(|| "the stream snapshot decoder produced no terminal".to_string())
}

pub struct Replica {
    terminal: ghostty::DisplayTerminal,
    scanner: InbandScanner,
    cell: CellSize,
    messages: Vec<StreamMessage>,
    replies: usize,
}

impl Replica {
    pub fn restore(
        snapshot: &[u8],
        nonce: u64,
        cell: CellSize,
        max_scrollback: usize,
    ) -> Result<Self, String> {
        let mut terminal = restore_snapshot(
            snapshot,
            cell,
            max_scrollback,
            ghostty::TerminalAppearance::default(),
        )?;
        terminal
            .set_resize_pull_scrollback(crate::pty::RESIZE_PULLS_SCROLLBACK)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            terminal,
            scanner: InbandScanner::new(nonce),
            cell,
            messages: Vec::new(),
            replies: 0,
        })
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), String> {
        for piece in self.scanner.feed(bytes) {
            match piece {
                Piece::Bytes(program) => {
                    self.terminal
                        .feed(&program)
                        .map_err(|error| error.to_string())?;
                }
                Piece::Message(value) => {
                    let message = parse_message(&value);
                    apply_message(&mut self.terminal, &message, self.cell)?;
                    if let StreamMessage::Resize { cell, .. } = &message
                        && cell.width > 0
                        && cell.height > 0
                    {
                        self.cell = *cell;
                    }
                    self.messages.push(message);
                }
            }
            for event in self.terminal.drain_events() {
                if matches!(event, ghostty::BackendEvent::WritePty(_)) {
                    self.replies += 1;
                }
            }
        }
        Ok(())
    }

    pub fn terminal(&mut self) -> &mut ghostty::DisplayTerminal {
        &mut self.terminal
    }

    pub fn messages(&self) -> &[StreamMessage] {
        &self.messages
    }

    pub fn unsent_replies(&self) -> usize {
        self.replies
    }
}

use paneflow_wire::data::CLOSE_GOING_AWAY;
pub use paneflow_wire::data::{
    CLOSE_RECONNECT, CLOSE_STREAM_ENDED, CLOSE_SURFACE_CLOSED, DataStream, InbandScanner,
    OpenError, Piece, Reject, StreamRead, TERMINAL_SUBPROTOCOL, Ticket, Token,
};

#[derive(Debug)]
pub enum StreamOpenError {
    SessionGone(String),
    Refused(String),
    Undecided(String),
    Rejected(Reject),
    Closed(Option<(u16, String)>),
    Abandoned,
    Disconnected(String),
    Io(String),
}

impl StreamOpenError {
    pub fn surface_closed(&self) -> bool {
        matches!(self, Self::Closed(Some((code, _))) if *code == CLOSE_SURFACE_CLOSED)
    }

    pub fn is_caller_undecided(&self) -> bool {
        matches!(self, Self::Undecided(_) | Self::Rejected(Reject::Undecided))
    }

    pub fn is_connection_lost(&self) -> bool {
        matches!(
            self,
            Self::Disconnected(_) | Self::Closed(None | Some((CLOSE_GOING_AWAY, _)))
        )
    }

    pub fn reconnect_required(&self) -> bool {
        matches!(self, Self::Closed(Some((code, _))) if *code == CLOSE_RECONNECT)
    }
}

impl std::fmt::Display for StreamOpenError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionGone(message)
            | Self::Refused(message)
            | Self::Undecided(message)
            | Self::Disconnected(message)
            | Self::Io(message) => formatter.write_str(message),
            Self::Rejected(Reject::Undecided) => formatter.write_str(
                "the server cannot tell yet whether this connection comes from a pane that is still starting",
            ),
            Self::Rejected(reason) => write!(formatter, "the data stream was rejected: {reason:?}"),
            Self::Closed(Some((code, reason))) => {
                write!(formatter, "the data stream closed with {code} {reason}")
            }
            Self::Closed(None) => formatter.write_str("the data stream closed"),
            Self::Abandoned => formatter.write_str("the window that asked for this terminal is gone"),
        }
    }
}

fn names_a_lost_server(kind: io::ErrorKind) -> bool {
    paneflow_wire::client::is_hang_up(kind)
        || matches!(
            kind,
            io::ErrorKind::NotFound
                | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::NotConnected
                | io::ErrorKind::NetworkDown
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable
        )
}

impl From<OpenError> for StreamOpenError {
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::Rejected(reason, _) => Self::Rejected(reason),
            OpenError::Closed(reason) => Self::Closed(reason),
            OpenError::Io(ref lost) if names_a_lost_server(lost.kind()) => {
                Self::Disconnected(error.to_string())
            }
            other => Self::Io(other.to_string()),
        }
    }
}

pub struct TerminalStream {
    pub stream: DataStream,
    pub snapshot: Vec<u8>,
    pub pending: Vec<u8>,
}

fn control_hello(client: &str) -> Value {
    json!({
        "type": "hello",
        "api_revision": paneflow_api::history::API_REVISION,
        "api_min_revision": paneflow_api::history::API_MIN_REVISION,
        "client": {
            "kind": "app",
            "platform": std::env::consts::OS,
            "name": client,
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

pub fn ticket(
    endpoint: &Path,
    client: &str,
    session: &SessionId,
    timeout: Duration,
) -> Result<Ticket, StreamOpenError> {
    let mut control = match Control::open(endpoint, &control_hello(client), timeout)
        .map_err(|error| StreamOpenError::Io(error.to_string()))?
    {
        Opened::Welcome(control) => control,
        Opened::Closed(reason) => return Err(StreamOpenError::Closed(reason)),
        Opened::Refused(response) => {
            return Err(StreamOpenError::Refused(format!(
                "the host refused /api/control with HTTP {}",
                response.status
            )));
        }
        Opened::Dropped => {
            return Err(StreamOpenError::Io(
                "the host dropped the control connection".to_string(),
            ));
        }
    };
    let reply = control
        .call(
            "data.connect",
            json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}),
        )
        .map_err(|error| StreamOpenError::Io(error.to_string()))?;
    if let Some(error) = reply.get("error") {
        let message = error["message"]
            .as_str()
            .unwrap_or("data.connect failed")
            .to_string();
        return Err(if error["code"] == "not_found" {
            StreamOpenError::SessionGone(message)
        } else {
            StreamOpenError::Refused(message)
        });
    }
    reply["payload"]["ticket"]
        .as_str()
        .and_then(Ticket::decode)
        .ok_or_else(|| StreamOpenError::Io(format!("data.connect answered {reply}")))
}

pub const SNAPSHOT_PROGRESS_BYTES: usize = 2 * 1024 * 1024;

pub fn read_snapshot(
    stream: &mut DataStream,
    progress_timeout: Duration,
    abandoned: &dyn Fn() -> bool,
) -> Result<(Vec<u8>, Vec<u8>), StreamOpenError> {
    let mut deadline = Instant::now() + progress_timeout;
    let mut progress = 0;
    let mut carry: Vec<u8> = Vec::new();
    let mut ended: Option<StreamOpenError> = None;
    let split = split_snapshot(|buffer| {
        while carry.is_empty() {
            if abandoned() {
                ended = Some(StreamOpenError::Abandoned);
                return Ok(0);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the stream snapshot did not arrive in time",
                ));
            }
            match stream.read(Duration::from_millis(250)) {
                StreamRead::Bytes(bytes) => {
                    progress += bytes.len();
                    if progress >= SNAPSHOT_PROGRESS_BYTES {
                        progress = 0;
                        deadline = Instant::now() + progress_timeout;
                    }
                    carry = bytes;
                }
                StreamRead::Idle => {}
                StreamRead::Closed(reason) => {
                    ended = Some(StreamOpenError::Closed(reason));
                    return Ok(0);
                }
                StreamRead::Dropped => {
                    ended = Some(StreamOpenError::Closed(None));
                    return Ok(0);
                }
            }
        }
        let count = buffer.len().min(carry.len());
        buffer[..count].copy_from_slice(&carry[..count]);
        carry.drain(..count);
        Ok(count)
    });
    if let Some(ended) = ended {
        return Err(ended);
    }
    let (snapshot, mut rest) = split.map_err(|error| StreamOpenError::Io(error.to_string()))?;
    rest.append(&mut carry);
    Ok((snapshot, rest))
}

pub fn open_terminal(
    endpoint: &Path,
    client: &str,
    session: &SessionId,
    timeout: Duration,
) -> Result<TerminalStream, StreamOpenError> {
    let ticket = ticket(endpoint, client, session, timeout)?;
    let stream = DataStream::hello(endpoint, TERMINAL_SUBPROTOCOL, ticket, timeout)?;
    TerminalStream::read(stream, timeout)
}

impl std::error::Error for StreamOpenError {}

impl TerminalStream {
    pub(crate) fn read(mut stream: DataStream, timeout: Duration) -> Result<Self, StreamOpenError> {
        let (snapshot, pending) = read_snapshot(&mut stream, timeout, &|| false)?;
        Ok(Self {
            stream,
            snapshot,
            pending,
        })
    }

    pub fn into_output(self) -> TerminalOutput {
        TerminalOutput {
            scanner: InbandScanner::new(self.stream.nonce()),
            stream: self.stream,
            pending: self.pending,
            exited: false,
        }
    }
}

pub struct TerminalOutput {
    stream: DataStream,
    scanner: InbandScanner,
    pending: Vec<u8>,
    exited: bool,
}

impl TerminalOutput {
    pub fn received(&self) -> u64 {
        self.stream.received() - self.pending.len() as u64
    }

    pub fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, StreamOpenError> {
        if self.exited {
            return Ok(None);
        }
        let bytes = if self.pending.is_empty() {
            match self.stream.read(wait) {
                StreamRead::Bytes(bytes) => bytes,
                StreamRead::Idle => return Ok(Some(Vec::new())),
                StreamRead::Closed(reason) => return Err(StreamOpenError::Closed(reason)),
                StreamRead::Dropped => return Err(StreamOpenError::Closed(None)),
            }
        } else {
            std::mem::take(&mut self.pending)
        };
        let mut output = Vec::new();
        for piece in self.scanner.feed(&bytes) {
            match piece {
                Piece::Bytes(bytes) if output.is_empty() => output = bytes,
                Piece::Bytes(bytes) => output.extend(bytes),
                Piece::Message(message) => {
                    self.exited |=
                        matches!(parse_message(&message), StreamMessage::ChildExited { .. });
                }
            }
        }
        Ok(Some(output))
    }

    pub fn follow(
        mut self,
        mut consume: impl FnMut(&[u8]) -> bool,
        mut active: impl FnMut() -> bool,
    ) -> Result<(), StreamOpenError> {
        while active() {
            let Some(bytes) = self.read(Duration::from_millis(250))? else {
                break;
            };
            if !bytes.is_empty() && !consume(&bytes) {
                break;
            }
        }
        self.close();
        Ok(())
    }

    pub fn close(self) {
        self.stream.close(CLOSE_STREAM_ENDED);
    }
}

pub fn resume_terminal(
    endpoint: &Path,
    token: Token,
    count: u64,
    timeout: Duration,
) -> Result<DataStream, StreamOpenError> {
    Ok(DataStream::resume(
        endpoint,
        TERMINAL_SUBPROTOCOL,
        token,
        count,
        timeout,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_round_trips_and_lists_only_the_palette_entries_that_differ() {
        let mut palette: Vec<[u8; 3]> = ghostty::default_palette()
            .iter()
            .copied()
            .map(rgb_of)
            .collect();
        palette[3] = [1, 2, 3];
        let appearance = SessionAppearance {
            foreground: [0xaa, 0xbb, 0xcc],
            background: [0x10, 0x20, 0x30],
            cursor: [0xff, 0x00, 0x7f],
            palette,
            dark: true,
        };
        let message = theme_message(&appearance);
        assert_eq!(message["palette"], json!(["3=010203"]));
        assert_eq!(message["foreground"], "aabbcc");
        assert_eq!(message["scheme"], "dark");
        assert_eq!(parse_message(&message), StreamMessage::Theme(appearance));
    }

    #[test]
    fn the_largest_facts_message_reaches_the_client_whole() {
        let facts = CurrentFacts {
            title: Some("\u{1}".repeat(ghostty::MAX_METADATA_BYTES)),
            cwd: Some("\u{1}".repeat(ghostty::MAX_METADATA_BYTES)),
            progress: Some(CurrentProgress {
                state: CurrentProgressState::Indeterminate,
                percent: Some(100),
                age_ms: u64::MAX,
            }),
            lost_inputs: Some(u64::MAX),
            remote_generation: Some(u64::MAX),
        };
        let nonce = paneflow_wire::data::random_nonce();
        let received = InbandScanner::new(nonce).feed(&encode(nonce, &facts_message(&facts)));
        let [Piece::Message(message)] = received.as_slice() else {
            panic!("the message was dropped: {} pieces", received.len());
        };
        assert_eq!(parse_message(message), StreamMessage::Facts(facts));
    }

    #[test]
    fn the_largest_missed_message_reaches_the_client_whole() {
        let missed = MissedRequests {
            notifications: (0..ghostty::MAX_RECENT_NOTIFICATIONS)
                .map(|_| MissedNotification {
                    number: u64::MAX,
                    title: "\u{1}".repeat(ghostty::MAX_METADATA_BYTES),
                    body: "\u{1}".repeat(ghostty::MAX_METADATA_BYTES),
                })
                .collect(),
            last_copy: Some(MissedCopy {
                number: u64::MAX,
                age_ms: u64::MAX,
                text: "\u{1b}".repeat(ghostty::MAX_CLIPBOARD_BYTES),
            }),
        };
        let nonce = paneflow_wire::data::random_nonce();
        let mut scanner = InbandScanner::new(nonce);
        let received: Vec<_> = encode(nonce, &missed_message(&missed))
            .chunks(paneflow_wire::data::MAX_STREAM_MESSAGE)
            .flat_map(|chunk| scanner.feed(chunk))
            .collect();
        let [Piece::Message(message)] = received.as_slice() else {
            panic!("the message was dropped: {} pieces", received.len());
        };
        assert!(parse_message(message) == StreamMessage::Missed(missed));
    }

    #[test]
    fn an_unknown_type_parses_as_unknown_and_applies_nothing() {
        assert_eq!(
            parse_message(&json!({"type": "future", "x": 1})),
            StreamMessage::Unknown
        );
        assert_eq!(
            parse_message(&json!({"type": "resize", "cols": 0, "rows": 4})),
            StreamMessage::Unknown
        );
    }
}
