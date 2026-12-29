use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use super::facts::ProcessRef;
use crate::descriptor::{Audience, Owner, Reply};

const HOST: Owner = Owner::Host;

pub const MAX_CHUNK_BYTES: usize = 0xF_0000;
pub const DEFAULT_CHUNK_BYTES: usize = 48 * 1024;
pub const MAX_ANCESTORS: usize = 16;

pub(super) const PROGRAM_HAS_ENDED: &str = "Input that names the program it is meant for, and a call or an event for a surface of another host, is refused with code conflict and reason program_replaced once that program has ended. Nothing was sent. Each client is told once: its next input goes to the program that runs now.";
pub(super) const LOST_ON_ITS_WAY: &str = "For a terminal of another host, the answer waits until that host has the input. When the link is cut first, the call fails with code conflict and reason input_unconfirmed: the input may have arrived and is not sent again. When what was lost did not end with Enter, the pieces that the same caller sends next are refused with reason input_after_a_loss, up to the one that ends with Enter and for 5 seconds at most once the connection is back, so that the end of a command never runs alone. A refusal never makes that wait longer. A caller that connected after the loss may be the same program, so it is refused within the same limit, unless it is known to run in another pane or on another device. For it, trying again is safe.";
const TARGET: &str = "Name the terminal with session, or with workspace_id and surface_id.";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScreenFormat {
    #[default]
    #[schemars(description = "The text alone")]
    Text,
    #[schemars(
        description = "One div with its own colors. Text is escaped, and only http, https and mailto links are kept"
    )]
    Html,
    #[schemars(description = "Text with the escape sequences that give it its colors and links")]
    Vt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    #[schemars(description = "The rows a program can write to, whatever a window shows")]
    Active,
    #[schemars(description = "Every row, from the oldest line kept to the last of the screen")]
    Screen,
    #[schemars(description = "The lines that scrolled above the screen")]
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CursorPosition {
    Cursor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CellPosition {
    #[schemars(description = "Where the rows are counted from")]
    pub space: Space,
    #[schemars(description = "Column, from 0")]
    pub x: u32,
    #[schemars(description = "Row, from 0")]
    pub y: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Position {
    Cursor(CursorPosition),
    Cell(CellPosition),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Area {
    #[schemars(description = "One end, included; the oldest line kept when absent")]
    pub from: Option<Position>,
    #[schemars(description = "The other end, included; the last cell of the screen when absent")]
    pub to: Option<Position>,
    #[serde(default)]
    #[schemars(description = "Take the columns between both ends on every row, as a block")]
    pub rectangle: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct VtExtra {
    #[schemars(description = "The 256 colors, and the default ones when a program changed them")]
    pub palette: bool,
    #[schemars(description = "The modes that are not at their usual value")]
    pub modes: bool,
    pub scrolling_region: bool,
    pub tabstops: bool,
    #[schemars(description = "The folder the program reported")]
    pub pwd: bool,
    #[schemars(description = "Whether modified keys are encoded the xterm way")]
    pub keyboard: bool,
    pub cursor: bool,
    #[schemars(description = "The style the next character gets")]
    pub style: bool,
    #[schemars(description = "The link the next character gets")]
    pub hyperlink: bool,
    pub protection: bool,
    pub kitty_keyboard: bool,
    pub charsets: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FormatParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[schemars(description = "text when absent")]
    pub format: Option<ScreenFormat>,
    #[schemars(description = "Every line kept and the screen when absent")]
    pub area: Option<Area>,
    #[schemars(description = "Drop the blanks at the end of each line")]
    pub trim: Option<bool>,
    #[schemars(description = "Join the lines the terminal wrapped")]
    pub unwrap: Option<bool>,
    #[schemars(description = "What a vt output also restores around the text")]
    pub extra: Option<VtExtra>,
    #[schemars(
        description = "Give the vt output that shows the same screen in a new terminal of the same size: wrapped lines joined, blanks kept, every extra. It takes no format, trim, unwrap or extra"
    )]
    pub replay: Option<bool>,
    #[schemars(
        description = "Most bytes of content in the reply, counted as JSON writes them, 983040 at most. The rest is read with terminal.blob_read. When absent the reply holds everything, or fails with too_large"
    )]
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FormattedScreen {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Reads the rest with terminal.blob_read; absent when nothing is left"
    )]
    pub id: Option<u64>,
    #[schemars(description = "Bytes of the whole output")]
    pub total: u64,
    #[schemars(description = "Whether content reaches the end of the output")]
    pub eof: bool,
}

method! {
    Format {
        name: "terminal.format",
        summary: "Read a terminal as text, HTML or escape sequences, whole or over an area.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "The output is one moment of the screen, even read in several calls. The server keeps the rest for one minute after each read and five minutes at most, for the caller that asked, and gives up its oldest outputs beyond four.",
            "While a program uses the alternate screen, the output shows that screen, which has no history.",
            "Once the program ended, only replay answers: it gives the last screen and its latest history, up to 2 MB in all, as long as the server keeps it. When the colors do not all fit, the oldest lines come without them.",
            "A program chooses its text, title and links: treat the output as untrusted.",
        ],
        params: FormatParams,
        result: FormattedScreen,
        examples: [
            ({"session": "123e4567-e89b-42d3-a456-426614174000", "unwrap": true, "trim": true} => {"content": "$ cargo test\nok", "total": 15, "eof": true}),
            ({"workspace_id": 1, "surface_id": 7, "format": "html", "area": {"from": {"space": "active", "x": 0, "y": 0}, "to": "cursor"}, "max_bytes": 65536} => {"content": "<div style=\"font-family: monospace; white-space: pre;\">", "id": 3, "total": 90112, "eof": false})
        ],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlobReadParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[schemars(
        description = "The id terminal.format or terminal.selection_copied gave; your newest output when absent"
    )]
    pub id: Option<u64>,
    #[schemars(
        description = "Byte to read from, 0 when absent. Add the UTF-8 length of what you read"
    )]
    pub offset: Option<u64>,
    #[schemars(
        description = "Most bytes of data in the reply, counted as JSON writes them: 49152 when absent, 983040 at most"
    )]
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Blob {
    pub id: u64,
    #[schemars(description = "Never cut inside a character")]
    pub data: String,
    #[schemars(description = "Bytes of the whole output")]
    pub total: u64,
    #[schemars(description = "Whether data reaches the end of the output")]
    pub eof: bool,
}

method! {
    BlobRead {
        name: "terminal.blob_read",
        summary: "Read the rest of an output terminal.format cut, or a long selection.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "Only the caller that asked for the output, or selected the text, can read it. It fails with not_found once the server no longer has it: call terminal.format again.",
        ],
        params: BlobReadParams,
        result: Blob,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "id": 3, "offset": 65536} => {"id": 3, "data": "the end</div>", "total": 65549, "eof": true})],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShownScreen {
    Primary,
    #[schemars(description = "The one full-screen programs use, without history")]
    Alternate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Mode {
    pub name: String,
    pub number: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Whether it is an ANSI mode rather than a DEC private one")]
    pub ansi: bool,
    pub set: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Whether a new terminal has it set")]
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalModes {
    pub screen: ShownScreen,
    #[schemars(description = "Every mode the terminal knows, ANSI ones first, then by number")]
    pub modes: Vec<Mode>,
}

method! {
    Modes {
        name: "terminal.modes",
        summary: "Tell which screen a terminal shows and which modes are set.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[TARGET],
        params: TerminalParams,
        result: TerminalModes,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"screen": "primary", "modes": [{"name": "bracketed_paste", "number": 2004, "set": true}]})],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InputMode {
    #[schemars(description = "Whether the system shows what is typed")]
    pub echo: bool,
    #[schemars(description = "Whether the system gives the program whole lines")]
    pub canonical: bool,
    #[schemars(description = "Whether the system turns Ctrl-C into an interrupt")]
    pub signals: bool,
}

method! {
    GetInputMode {
        name: "terminal.input_mode",
        summary: "Tell how the system treats what is typed in a terminal, such as while a password is asked.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "echo false with canonical true is a program reading a hidden line: a password. Shells and editors that draw what is typed themselves turn off both.",
            "A program that reads a password one key at a time looks like an editor. Several Windows programs do.",
            "It tells the state of the terminal on this computer: a program reached through ssh or inside a multiplexer hides its own.",
        ],
        params: TerminalParams,
        result: InputMode,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"echo": false, "canonical": true, "signals": true})],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CellPixels {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DesiredSize {
    pub client_id: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<CellPixels>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
    #[schemars(description = "Size of one cell in pixels")]
    pub cell: CellPixels,
    #[schemars(description = "The client whose size the terminal follows, or null")]
    pub owner: Option<String>,
    #[schemars(description = "The size each client wants, the newest first")]
    pub desired: Vec<DesiredSize>,
}

method! {
    GetSize {
        name: "terminal.size",
        summary: "Tell the size of a terminal, who sets it, and the size each client wants.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[TARGET],
        params: TerminalParams,
        result: TerminalSize,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"cols": 120, "rows": 40, "cell": {"width": 9, "height": 18}, "owner": "client:1", "desired": [{"client_id": "client:1", "cols": 120, "rows": 40, "updated_at_ms": 1763600000000u64}]})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TitleResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent when no program set one")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process in the foreground when the title was set")]
    pub owner: Option<ProcessRef>,
}

method! {
    GetTitle {
        name: "terminal.title",
        summary: "Read the title a program gave its terminal, and which program did.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[TARGET],
        params: TerminalParams,
        result: TitleResult,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"title": "cargo build", "owner": {"pid": 4242, "name": "cargo"}})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CwdResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent when no program reported one")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process in the foreground when the folder was reported")]
    pub owner: Option<ProcessRef>,
}

method! {
    GetCwd {
        name: "terminal.cwd",
        summary: "Read the folder a program reported to its terminal, and which program did.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "It is what a program wrote in the terminal. terminal.process reads the folder of the process itself.",
        ],
        params: TerminalParams,
        result: CwdResult,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"cwd": "/home/me/project", "owner": {"pid": 4242, "name": "zsh"}})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Exactly one of text, paste and key")]
pub struct InputPart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Text sent as it is, control characters included")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Text sent the way a paste is: between paste markers when the program asked for them, otherwise with each line break as a carriage return. Control characters become spaces"
    )]
    pub paste: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "A key pressed and released, such as enter, ctrl+c or shift-tab. It never triggers a shortcut"
    )]
    pub key: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InputParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[schemars(description = "What to send, in order", length(min = 1))]
    pub parts: Vec<InputPart>,
}

pub const INPUT_UNCONFIRMED: &str = "input_unconfirmed";
pub const REFUSED_AFTER_A_LOSS_S: u64 = 5;
pub const INPUT_AFTER_A_LOSS: &str = "input_after_a_loss";
pub const PROGRAM_REPLACED: &str = "program_replaced";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InputResult {
    #[schemars(description = "Bytes the program receives for the whole list")]
    pub bytes_written: u64,
}

method! {
    SendInput {
        name: "terminal.input",
        summary: "Send text, pastes and keys to a terminal as one write that no other input can split.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            TARGET,
            "One part that is wrong refuses the whole list with bad_request, and nothing is sent.",
            LOST_ON_ITS_WAY,
        ],
        params: InputParams,
        result: InputResult,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "parts": [{"paste": "cargo test"}, {"key": "enter"}]} => {"bytes_written": 11})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Numeric id of its user; absent on Windows")]
    pub user_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Name of its user, with the domain on Windows")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The file it runs")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The path it was started with, when it leads to the same file")]
    pub invoked_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The name it was started with. Its arguments are never given")]
    pub argv0: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The script an interpreter runs")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LastExit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent when the server could not learn it")]
    pub code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why the server could not follow the program to its end")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "How the program ended; absent while it runs")]
    pub last_exit: Option<LastExit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The program the terminal was started with, usually a shell")]
    pub child: Option<ProcessInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process that has the terminal now")]
    pub foreground: Option<ProcessInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The parents of foreground, the nearest first, up to child. Absent when child has the terminal, or when the chain is over 16 or was cut by an exit"
    )]
    pub ancestors: Vec<ProcessInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Home folder the program was started with")]
    pub home: Option<String>,
}

method! {
    GetProcess {
        name: "terminal.process",
        summary: "Tell which process has a terminal now, and its parents up to the shell, without their arguments.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "For a wrapper such as sudo, git, cargo or npm that runs a single command, foreground is that command and the wrapper is among the ancestors. On Windows no process owns the console: foreground is the newest program the shell started.",
        ],
        params: TerminalParams,
        result: ProcessResult,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {
            "child": {"pid": 4200, "name": "zsh", "user_id": 1000, "user": "me", "path": "/usr/bin/zsh", "argv0": "-zsh", "cwd": "/home/me"},
            "foreground": {"pid": 4242, "name": "python3", "user_id": 1000, "user": "me", "path": "/usr/bin/python3.14", "argv0": "python3", "script": "/home/me/serve.py", "cwd": "/home/me"},
            "ancestors": [{"pid": 4200, "name": "zsh", "user_id": 1000, "user": "me", "path": "/usr/bin/zsh", "argv0": "-zsh", "cwd": "/home/me"}],
            "home": "/home/me"
        })],
    }
}
