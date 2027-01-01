use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::command::{GitProfile, git};
use crate::snapshot::{IndexSnapshot, MODE_TYPE_MASK, remaining, scratch_path, stdout_of};

const HASH_STDOUT_CAP: u64 = 64 * 1024 * 1024;
const ATTRIBUTES_FILE: &str = ".gitattributes";
const ATTRIBUTES_CAP: u64 = 100 * 1024 * 1024;
const REGULAR_FILE_TYPE: u32 = 0o100000;

pub(crate) struct ObjectSink<'a> {
    pub objects: &'a Path,
}

struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion {
    Filtered,
    Literal,
}

pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn link_target_bytes(target: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        target.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        target.to_string_lossy().replace('\\', "/").into_bytes()
    }
}

fn create_parent(path: &Path) -> Result<(), String> {
    match path.parent() {
        Some(parent) => std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display())),
        None => Ok(()),
    }
}

fn copy_without_mapping(source: &Path, target: &Path) -> std::io::Result<()> {
    let mut reader = std::fs::File::open(source)?;
    let mut writer = std::fs::File::create(target)?;
    std::io::copy(&mut reader, &mut writer)?;
    writer.flush()
}

fn quoted_stdin_path(path: &[u8]) -> Vec<u8> {
    if !path.contains(&b'\n') && path.first() != Some(&b'"') {
        return path.to_vec();
    }
    let mut quoted = vec![b'"'];
    for byte in path {
        match byte {
            b'"' => quoted.extend_from_slice(b"\\\""),
            b'\\' => quoted.extend_from_slice(b"\\\\"),
            b'\n' => quoted.extend_from_slice(b"\\n"),
            other => quoted.push(*other),
        }
    }
    quoted.push(b'"');
    quoted
}

fn ancestor_dirs(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::once(&path[..0]).chain(
        path.iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'/')
            .map(|(index, _)| &path[..index]),
    )
}

fn copy_attributes(
    snapshot: &IndexSnapshot,
    mirror: &Path,
    dir: &[u8],
    deadline: Instant,
) -> Result<(), String> {
    let relative = path_from_bytes(dir);
    let toplevel = &snapshot.location().toplevel;
    let source = toplevel.join(&relative).join(ATTRIBUTES_FILE);
    let target = mirror.join(&relative).join(ATTRIBUTES_FILE);
    let is_plain_file = std::fs::symlink_metadata(&source).is_ok_and(|meta| meta.is_file());
    if !is_plain_file {
        let Some(indexed) = indexed_attributes(snapshot, dir, deadline)? else {
            return Ok(());
        };
        create_parent(&target)?;
        return std::fs::write(&target, indexed)
            .map_err(|error| format!("cannot write {}: {error}", target.display()));
    }
    create_parent(&target)?;
    copy_without_mapping(&source, &target)
        .map_err(|error| format!("cannot copy {}: {error}", source.display()))
}

fn indexed_attributes(
    snapshot: &IndexSnapshot,
    dir: &[u8],
    deadline: Instant,
) -> Result<Option<Vec<u8>>, String> {
    let mut name = dir.to_vec();
    if !name.is_empty() {
        name.push(b'/');
    }
    name.extend_from_slice(ATTRIBUTES_FILE.as_bytes());
    let Some(entry) = snapshot.stage_zero(&name) else {
        return Ok(None);
    };
    if entry.mode & MODE_TYPE_MASK != REGULAR_FILE_TYPE {
        return Ok(None);
    }
    let asked = snapshot.git(&["cat-file", "blob", &entry.oid])?;
    stdout_of(asked, deadline, ATTRIBUTES_CAP).map(Some)
}

pub(crate) fn hash_worktree_files(
    snapshot: &IndexSnapshot,
    paths: &[&[u8]],
    sink: Option<&ObjectSink<'_>>,
    deadline: Instant,
) -> Result<Vec<Option<String>>, String> {
    let mut hashes = vec![None; paths.len()];
    if paths.is_empty() {
        return Ok(hashes);
    }
    let location = snapshot.location();
    let mirror = ScratchDir(scratch_path("mirror")?);
    std::fs::create_dir_all(&mirror.0)
        .map_err(|error| format!("cannot create {}: {error}", mirror.0.display()))?;
    let mut groups: [(Conversion, Vec<usize>); 2] = [
        (Conversion::Filtered, Vec::new()),
        (Conversion::Literal, Vec::new()),
    ];
    let mut attribute_dirs: BTreeSet<&[u8]> = BTreeSet::new();
    for (index, path) in paths.iter().enumerate() {
        if !crate::paths::is_a_plain_name(&String::from_utf8_lossy(path)) {
            continue;
        }
        let relative = path_from_bytes(path);
        let source = location.toplevel.join(&relative);
        let target = mirror.0.join(&relative);
        let Ok(metadata) = std::fs::symlink_metadata(&source) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            let Ok(link) = std::fs::read_link(&source) else {
                continue;
            };
            create_parent(&target)?;
            std::fs::write(&target, link_target_bytes(&link))
                .map_err(|error| format!("cannot write {}: {error}", target.display()))?;
            groups[1].1.push(index);
        } else if metadata.is_file() {
            create_parent(&target)?;
            if copy_without_mapping(&source, &target).is_err() {
                continue;
            }
            attribute_dirs.extend(ancestor_dirs(path));
            groups[0].1.push(index);
        }
    }
    for dir in attribute_dirs {
        copy_attributes(snapshot, &mirror.0, dir, deadline)?;
    }
    for (conversion, members) in &groups {
        if members.is_empty() {
            continue;
        }
        let oids = run_hash_object(
            snapshot,
            &mirror.0,
            paths,
            members,
            *conversion,
            sink,
            deadline,
        )?;
        for (member, oid) in members.iter().zip(oids) {
            hashes[*member] = Some(oid);
        }
    }
    Ok(hashes)
}

fn run_hash_object(
    snapshot: &IndexSnapshot,
    mirror: &Path,
    paths: &[&[u8]],
    members: &[usize],
    conversion: Conversion,
    sink: Option<&ObjectSink<'_>>,
    deadline: Instant,
) -> Result<Vec<String>, String> {
    let location = snapshot.location();
    let mut git_dir = std::ffi::OsString::from("--git-dir=");
    git_dir.push(&location.git_dir);
    let mut work_tree = std::ffi::OsString::from("--work-tree=");
    work_tree.push(mirror);
    let mut args: Vec<std::ffi::OsString> = vec![git_dir, work_tree, "hash-object".into()];
    if sink.is_some() {
        args.push("-w".into());
    }
    if conversion == Conversion::Literal {
        args.push("--no-filters".into());
    }
    args.push("--stdin-paths".into());
    let mut command = git(GitProfile::Probe, args);
    command.current_dir(mirror);
    snapshot.apply(&mut command);
    if let Some(sink) = sink {
        command.env("GIT_OBJECT_DIRECTORY", sink.objects);
        command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &location.objects);
    }
    if conversion == Conversion::Filtered {
        snapshot.remember_the_filters_in(&mut command)?;
    }
    let mut stdin = Vec::new();
    for member in members {
        stdin.extend_from_slice(&quoted_stdin_path(paths[*member]));
        stdin.push(b'\n');
    }
    let (output, truncated) = crate::command::run_feeding_stdin_keeping_stdout_head(
        command,
        stdin,
        remaining(deadline)?,
        HASH_STDOUT_CAP,
    )
    .map_err(|error| error.of("git hash-object"))?;
    if !output.status.success() || truncated {
        return Err(format!(
            "git hash-object failed: {}",
            crate::command::why_git_failed(&output.stderr, None)
        ));
    }
    let oids: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    if oids.len() != members.len() {
        return Err(format!(
            "git hash-object printed {} ids for {} files",
            oids.len(),
            members.len()
        ));
    }
    Ok(oids)
}
