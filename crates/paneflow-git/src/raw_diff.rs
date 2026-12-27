use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use crate::command::{GitProfile, git};
use crate::snapshot::{IndexSnapshot, describe, remaining};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawRecord {
    pub old_mode: u32,
    pub new_mode: u32,
    pub old_oid: String,
    pub new_oid: String,
    pub status: String,
    pub source: Option<Vec<u8>>,
    pub path: Vec<u8>,
}

impl RawRecord {
    pub fn letter(&self) -> u8 {
        self.status.as_bytes().first().copied().unwrap_or(b'M')
    }

    pub fn new_side_is_unhashed(&self) -> bool {
        is_null_oid(&self.new_oid)
    }
}

pub fn is_null_oid(oid: &str) -> bool {
    !oid.is_empty() && oid.bytes().all(|byte| byte == b'0')
}

pub(crate) fn parse_raw_z(raw: &[u8], truncated: bool) -> Vec<RawRecord> {
    let complete = if truncated {
        raw.iter()
            .rposition(|byte| *byte == 0)
            .map_or(&raw[..0], |last| &raw[..=last])
    } else {
        raw
    };
    let mut fields = complete.split(|byte| *byte == 0);
    let mut records = Vec::new();
    while let Some(header) = fields.next() {
        if header.is_empty() {
            continue;
        }
        let Some(record) = parse_header(header, &mut fields) else {
            break;
        };
        records.push(record);
    }
    records
}

fn parse_header<'a>(
    header: &[u8],
    paths: &mut impl Iterator<Item = &'a [u8]>,
) -> Option<RawRecord> {
    let header = std::str::from_utf8(header).ok()?.strip_prefix(':')?;
    let mut parts = header.split(' ');
    let old_mode = u32::from_str_radix(parts.next()?, 8).ok()?;
    let new_mode = u32::from_str_radix(parts.next()?, 8).ok()?;
    let old_oid = parts.next()?.to_string();
    let new_oid = parts.next()?.to_string();
    let status = parts.next()?.to_string();
    let first = paths.next()?.to_vec();
    let (source, path) = if matches!(status.as_bytes().first(), Some(b'R' | b'C')) {
        (Some(first), paths.next()?.to_vec())
    } else {
        (None, first)
    };
    Some(RawRecord {
        old_mode,
        new_mode,
        old_oid,
        new_oid,
        status,
        source,
        path,
    })
}

pub(crate) fn render_raw_z(records: &[RawRecord]) -> Vec<u8> {
    let mut out = Vec::new();
    for record in records {
        out.extend_from_slice(
            format!(
                ":{:06o} {:06o} {} {} {}",
                record.old_mode, record.new_mode, record.old_oid, record.new_oid, record.status
            )
            .as_bytes(),
        );
        out.push(0);
        if let Some(source) = &record.source {
            out.extend_from_slice(source);
            out.push(0);
        }
        out.extend_from_slice(&record.path);
        out.push(0);
    }
    out
}

pub(crate) fn literal_pathspec(prefix: &[u8]) -> Option<OsString> {
    if prefix.is_empty() {
        return None;
    }
    let mut spec = OsString::from(":(top,literal)");
    spec.push(crate::worktree_content::path_from_bytes(prefix).as_os_str());
    Some(spec)
}

pub(crate) fn in_scope(path: &[u8], prefix: &[u8]) -> bool {
    path.starts_with(prefix)
}

pub(crate) const RAW_RECORD_SIZE_FACTOR: u64 = 32;

pub(crate) struct Listing {
    pub stdout: Vec<u8>,
    pub truncated: bool,
    pub stderr: Vec<u8>,
}

pub(crate) fn run_listing(
    command: Command,
    deadline: Instant,
    stdout_cap: u64,
) -> Result<Listing, String> {
    let label = describe(&command);
    let asked_in = command.get_current_dir().map(Path::to_path_buf);
    let (output, truncated) =
        crate::command::run_keeping_stdout_head(command, remaining(deadline)?, stdout_cap)
            .map_err(|error| error.of(&label))?;
    if output.status.success() || truncated {
        Ok(Listing {
            stdout: output.stdout,
            truncated,
            stderr: output.stderr,
        })
    } else {
        Err(format!(
            "{label} failed: {}",
            crate::command::why_git_failed(&output.stderr, asked_in.as_deref())
        ))
    }
}

pub(crate) fn head_is_unborn(snapshot: &IndexSnapshot, deadline: Instant) -> Result<bool, String> {
    let mut command = git(
        GitProfile::Probe,
        ["rev-parse", "-q", "--verify", "HEAD^{commit}"],
    );
    command.current_dir(snapshot.cwd());
    let output = crate::command::run(command, remaining(deadline)?, 4096)
        .map_err(|error| error.of("git rev-parse"))?;
    Ok(!output.status.success() && output.stdout.is_empty())
}
