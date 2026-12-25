use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::surface_type::SurfaceMethod;
use crate::descriptor::{params_schema, result_schema};

pub const FILES_SURFACE: &str = "files";
pub const UPLOAD: &str = "upload:";
pub const DOWNLOAD: &str = "download:";

const REF: &str = "The ref to give data.connect next";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilesOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The folder relative paths start from; the home folder of the server's account when absent"
    )]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadBeginParams {
    #[serde(rename = "ref")]
    #[schemars(description = "upload: followed by a new UUID; data.connect takes it next")]
    pub reference: String,
    #[schemars(
        description = "Where to copy to: an existing folder takes every root, and a name that does not exist yet becomes the name of a single root. A trailing separator asks for a folder"
    )]
    pub path: String,
    #[schemars(description = "How many top-level entries the tar holds")]
    pub roots: u64,
    #[schemars(description = "How many files, folders and links the tar holds, roots included")]
    pub entries: u64,
    #[schemars(description = "How many bytes the files of the tar hold together")]
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Replace the files that are already there. Without it they are kept and told as failures; a folder is never replaced"
    )]
    pub replace: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadBegun {
    #[schemars(description = "The full path the copy goes to")]
    pub path: String,
    #[schemars(description = "How long the ref waits for its stream, in milliseconds")]
    pub expires_in_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DownloadBeginParams {
    #[serde(rename = "ref")]
    #[schemars(description = "download: followed by a new UUID; data.connect takes it next")]
    pub reference: String,
    #[schemars(
        description = "What to copy. A path that does not exist may hold the patterns *, ? and [a-z] in any of its parts"
    )]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Copy folders with what they hold; without it a folder is refused")]
    pub recursive: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DownloadBegun {
    #[schemars(description = "How many top-level entries the tar will hold")]
    pub roots: u64,
    #[schemars(description = "How many files, folders and links it will hold at most")]
    pub entries: u64,
    #[schemars(description = "How many bytes its files will hold together at most")]
    pub size: u64,
    #[schemars(description = "How long the ref waits for its stream, in milliseconds")]
    pub expires_in_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The folder to list; the one of the surface when absent")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The next of the page before, to read on")]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 1, max = 2000),
        description = "The most entries to return; 500 when absent"
    )]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    #[default]
    File,
    Folder,
    Link,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub name: String,
    #[schemars(
        description = "False when the name on the disk is not Unicode: name then shows it with replacement characters and no method can take it"
    )]
    pub name_is_exact: bool,
    #[schemars(description = "What it is; a link is never followed")]
    pub kind: FileKind,
    #[schemars(description = "Bytes of a file; 0 for anything else")]
    pub size: u64,
    #[schemars(description = "When it was last changed, in RFC 3339 and UTC")]
    pub modified: Option<String>,
    #[schemars(description = "Where a link leads, as it is written in the link")]
    pub target: Option<String>,
    #[schemars(description = "Whether a link leads to a folder that exists")]
    pub leads_to_a_folder: bool,
    pub hidden: bool,
    pub read_only: bool,
    #[schemars(description = "The Unix permission bits in octal, such as 0644; null on Windows")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileListing {
    #[schemars(description = "The full path of the folder")]
    pub path: String,
    #[schemars(description = "Sorted by name")]
    pub entries: Vec<FileEntry>,
    #[schemars(description = "How many entries the folder holds")]
    pub total: u64,
    #[schemars(description = "Give it as after to read the next page; null on the last one")]
    pub next: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameParams {
    pub path: String,
    #[schemars(description = "The new name, in the same folder. It must be free")]
    pub name: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NewKind {
    #[default]
    File,
    Folder,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateFileParams {
    #[schemars(description = "What to create, in a folder that exists. The name must be free")]
    pub path: String,
    #[serde(default)]
    pub kind: NewKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashParams {
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilePath {
    #[schemars(description = "The full path")]
    pub path: String,
}

fn method<P: JsonSchema, R: JsonSchema>(description: String) -> SurfaceMethod {
    SurfaceMethod {
        description,
        input_schema: params_schema::<P>().to_value(),
        output_schema: result_schema::<R>().to_value(),
        actions: Vec::new(),
    }
}

pub fn options_schema() -> serde_json::Value {
    params_schema::<FilesOptions>().to_value()
}

pub fn methods() -> BTreeMap<String, SurfaceMethod> {
    let entries = [
        (
            "upload_begin",
            method::<UploadBeginParams, UploadBegun>(format!(
                "Prepares a copy to the server's machine. {REF}. Send one PAX tar on the stream, \
                 then finish writing: the server answers with JSON {{placed, failed, failures}}, \
                 where each failure has a path, a reason and a message, and ends with ok. Nothing \
                 has its final name before the whole tar arrived; a stream that is cut, or a tar \
                 that is not safe, leaves nothing"
            )),
        ),
        (
            "download_begin",
            method::<DownloadBeginParams, DownloadBegun>(format!(
                "Prepares a copy from the server's machine. {REF}. The stream gives one PAX tar \
                 and ends with ok. A file that cannot be read does not stop the others: a global \
                 header with the record PANEFLOW.failed tells its path, reason and message, and \
                 also withdraws the entry just before it when it names the same path"
            )),
        ),
        (
            "list",
            method::<ListParams, FileListing>("Lists a folder, one page at a time".into()),
        ),
        (
            "rename",
            method::<RenameParams, FilePath>(
                "Changes the name of a file or folder, and never replaces another one".into(),
            ),
        ),
        (
            "create",
            method::<CreateFileParams, FilePath>("Creates an empty file or a folder".into()),
        ),
        (
            "trash",
            method::<TrashParams, FilePath>(
                "Moves a file or folder to the trash of the server's machine. When it cannot go \
                 there, the call fails and the file stays: nothing is deleted for good"
                    .into(),
            ),
        ),
    ];
    entries
        .into_iter()
        .map(|(name, method)| (name.to_string(), method))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_checks_every_keyword_of_the_schemas() {
        for (name, method) in methods() {
            for schema in [&method.input_schema, &method.output_schema] {
                let unknown = crate::schema::unsupported_keywords(schema);
                assert_eq!(unknown, [""; 0], "{name}");
            }
        }
        assert!(crate::schema::unsupported_keywords(&options_schema()).is_empty());
    }
}
