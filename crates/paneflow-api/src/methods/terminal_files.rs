use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use crate::descriptor::{Audience, Owner, Reply};

pub const UPLOAD: &str = "upload:";
pub const DOWNLOAD: &str = "download:";
pub const DROP: &str = "drop:";
pub const LARGEST_FILE: u64 = 100 * 1024 * 1024;
pub const LARGEST_BATCH: u64 = 1024 * 1024 * 1024;
pub const MOST_KEPT: u64 = 2 * 1024 * 1024 * 1024;
pub const MOST_ENTRIES_LISTED: u32 = 2000;
pub const MOST_ITEMS_DROPPED: usize = 1000;

const HOST: Owner = Owner::Host;
const TARGET: &str = "Name the terminal with session, or with workspace_id and surface_id.";
const NOT_IN_A_SANDBOX: &str = "A pane in a sandbox is refused.";
const WHERE_IT_READS: &str = "A relative path starts from the folder of the program that has the terminal, and ~ is the home folder of the server's account.";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListDirParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[schemars(
        description = "The folder to list; the one of the program that has the terminal when absent"
    )]
    pub path: Option<String>,
    #[schemars(description = "Only the names that start with this, whatever their case")]
    pub prefix: Option<String>,
    #[schemars(
        range(min = 1, max = 2000),
        description = "The most entries to return; 2000 when absent"
    )]
    pub limit: Option<u32>,
    #[schemars(description = "true: list files too, and not only folders")]
    pub files: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirStatus {
    #[default]
    Ok,
    Missing,
    NotDir,
    Denied,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DirEntry {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Whether it is a symbolic link. file tells what the link leads to, and a link that leads nowhere is left out"
    )]
    pub symlink: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Whether it is a file rather than a folder")]
    pub file: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DirListing {
    #[schemars(description = "The full path of the folder")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The home folder of the server's account")]
    pub home: Option<String>,
    pub status: DirStatus,
    #[schemars(description = "In the order the disk gives them")]
    pub entries: Vec<DirEntry>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Whether more entries match than were returned")]
    pub truncated: bool,
}

method! {
    ListDir {
        name: "terminal.list_dir",
        summary: "List a folder as the program in a terminal sees it, to complete a path.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[TARGET, WHERE_IT_READS, NOT_IN_A_SANDBOX],
        params: ListDirParams,
        result: DirListing,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "path": "~/dev", "prefix": "pane"} => {
            "path": "/home/me/dev", "home": "/home/me", "status": "ok", "entries": [{"name": "paneflow"}]
        })],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClipboardReadParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[schemars(
        description = "The id terminal.clipboard_written gave; the newest copy when absent or 0"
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

method! {
    ClipboardRead {
        name: "terminal.clipboard_read",
        summary: "Read, part by part, the last text a program in a terminal copied.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "It gives what the program itself sent with OSC 52, for a minute, and never the clipboard of the user: nothing the user copied elsewhere is there. It fails with not_found when there is no such copy any more.",
            NOT_IN_A_SANDBOX
        ],
        params: ClipboardReadParams,
        result: super::terminal::Blob,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"id": 3, "data": "copied", "total": 6, "eof": true})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UploadParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[serde(rename = "ref")]
    #[schemars(description = "upload: followed by a new UUID; data.connect takes it next")]
    pub reference: String,
    #[schemars(description = "The name of the file. Only its last part is kept")]
    pub name: String,
    #[schemars(description = "Exactly how many bytes the stream will hold")]
    pub size: u64,
    #[schemars(
        description = "A new UUID the files of one paste share. Give batch, index and count together, or none of them for a single file"
    )]
    pub batch: Option<String>,
    #[schemars(description = "The place of this file in the batch, from 0")]
    pub index: Option<u32>,
    #[schemars(
        description = "How many files the batch has",
        range(min = 1, max = 1000)
    )]
    pub count: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UploadReady {
    #[schemars(description = "How long the ref waits for its stream, in milliseconds")]
    pub expires_in_ms: u64,
}

method! {
    Upload {
        name: "terminal.upload_begin",
        summary: "Send a file to the server and type its path into a terminal.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "Give surface_id and ref to data.connect, send the bytes of the file, then finish writing. The stream ends with ok once the file arrived, and the paths of the batch are typed in order when its last file did, quoted for the program that has the terminal and without a line end.",
            "Any other code means that nothing was typed and nothing was left on the disk; the stream then gives the reason as text before it ends. A batch that failed cannot be used again: start one with a new UUID.",
            "A file takes at most 100 MiB and a batch 1 GiB. The server keeps 2 GiB for each terminal, drops the oldest files first, and all of them when the terminal closes. It leaves 2 GiB of the disk free.",
            NOT_IN_A_SANDBOX
        ],
        params: UploadParams,
        result: UploadReady,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "ref": "upload:123e4567-e89b-42d3-a456-426614174001", "name": "report.pdf", "size": 48213} => {"expires_in_ms": 60000})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[serde(rename = "ref")]
    #[schemars(description = "download: followed by a new UUID; data.connect takes it next")]
    pub reference: String,
    #[schemars(description = "The file to read, as the terminal shows it")]
    pub path: String,
    #[schemars(
        description = "The version you already have. When the file still has it, the answer is not_modified and the ref is not used"
    )]
    pub if_none_match: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadReady {
    #[schemars(description = "The full path of the file")]
    pub path: String,
    pub name: String,
    #[schemars(description = "Bytes the stream will hold")]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When it was last changed, in RFC 3339 and UTC")]
    pub modified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Changes whenever the file does. Absent when the file changed within the last second, because it may still be written"
    )]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "The file still has the version you gave: open no stream")]
    pub not_modified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "How long the ref waits for its stream, in milliseconds")]
    pub expires_in_ms: Option<u64>,
}

method! {
    Download {
        name: "terminal.download_begin",
        summary: "Read a file a terminal names, from the server's machine.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            WHERE_IT_READS,
            "The server opens the file at once, so the stream gives that file even when another one takes its name. Give surface_id and ref to data.connect: the stream holds size bytes and ends with ok, or with internal when the file was cut meanwhile.",
            NOT_IN_A_SANDBOX
        ],
        params: DownloadParams,
        result: DownloadReady,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "ref": "download:123e4567-e89b-42d3-a456-426614174002", "path": "out/plot.png"} => {
            "path": "/home/me/out/plot.png", "name": "plot.png", "size": 48213, "modified_at": "2026-12-25T10:00:00Z", "version": "9f2c4be1a07d3365", "expires_in_ms": 60000
        })],
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DroppedKind {
    #[default]
    File,
    Directory,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DroppedItem {
    pub kind: DroppedKind,
    #[schemars(description = "The name the copy gets; the last part of path when absent")]
    pub name: Option<String>,
    #[schemars(
        description = "Bytes of its files; needed for an item the server cannot open itself"
    )]
    pub size: Option<u64>,
    #[schemars(
        description = "Its full path, only when you run on the machine of the server. An item the server can open is pasted as it is and never copied"
    )]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DropParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    #[schemars(length(min = 1))]
    pub items: Vec<DroppedItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemToSend {
    #[schemars(description = "Which item of the drop, from 0")]
    pub item: u32,
    #[serde(rename = "ref")]
    #[schemars(description = "The ref to give data.connect; it opens once")]
    pub reference: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Dropped {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The items whose content the server needs. Absent when the paths are already pasted"
    )]
    pub send: Vec<ItemToSend>,
}

method! {
    Drop {
        name: "terminal.drop",
        summary: "Drop files and folders on a terminal: paste their paths, after a copy when they are on another machine.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            TARGET,
            "For each entry of send, give surface_id and ref to data.connect and send one PAX tar with a single top-level entry of the kind of the item, then finish writing. At most 1000 items can need a copy. Send a few items at a time, and open each stream within a minute.",
            "At the prompt of a shell the copies go to its folder and ./name is pasted. Otherwise they go to a folder of the server, under the limits of terminal.upload_begin, and their full paths are pasted. A name that is taken gets a number, and nothing is replaced. When the program is no shell, a path that no quoting makes safe for every shell behind it is refused.",
            "The paths are pasted together in the order of the items once every copy arrived, quoted for the program that has the terminal and without a line end. The code of the last stream is the result of the whole drop: any code but ok means that nothing was pasted and no copy was left. The stream then gives the reason as text before it ends.",
            NOT_IN_A_SANDBOX
        ],
        params: DropParams,
        result: Dropped,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "items": [{"kind": "file", "name": "report.pdf", "size": 48213}]} => {
            "send": [{"item": 0, "ref": "drop:123e4567-e89b-42d3-a456-426614174003"}]
        })],
    }
}
