#[cfg(windows)]
mod junction;

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;
#[cfg(windows)]
use std::time::{Duration, Instant};

use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value as LuaValue};

use crate::error::located;
use crate::options::{self, nil_and, one};
use crate::runtime::{Shared, shared};

pub const MAX_PENDING: usize = 64;
pub const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_LIST_ENTRIES: usize = 100_000;
#[cfg(windows)]
const BUSY_PATIENCE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Link,
    Other,
}

impl Kind {
    fn of(kind: fs::FileType) -> Self {
        if kind.is_symlink() {
            Self::Link
        } else if kind.is_dir() {
            Self::Directory
        } else if kind.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Link => "link",
            Self::Other => "other",
        }
    }
}

struct Stat {
    kind: Kind,
    size: u64,
    mtime: Option<f64>,
    executable: bool,
}

struct Entry {
    name: String,
    kind: Kind,
    link: bool,
}

struct Pending(Arc<AtomicUsize>);

impl Pending {
    fn begin(count: &Arc<AtomicUsize>) -> Option<Self> {
        let held = Self(count.clone());
        (count.fetch_add(1, Ordering::AcqRel) < MAX_PENDING).then_some(held)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn off_thread<T: Send + 'static>(
    shared: &Shared,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, String> {
    let Some(pending) = Pending::begin(&shared.file_operations) else {
        return Err(format!(
            "{MAX_PENDING} file operations are already running, the most a script may have at once"
        ));
    };
    let done = shared
        .executor
        .offload("file", move || {
            let _pending = pending;
            work().map_err(|error| error.to_string())
        })
        .await;
    done.unwrap_or_else(|| Err("no thread could be started for the file operation".to_string()))
}

fn path_argument(
    lua: &Lua,
    shared: &Shared,
    what: &str,
    value: &LuaValue,
) -> mlua::Result<PathBuf> {
    let LuaValue::String(text) = value else {
        return Err(located(
            lua,
            format!(
                "{what}: the path must be a string, not a {}",
                value.type_name()
            ),
        ));
    };
    let text = text
        .to_str()
        .map_err(|_| located(lua, format!("{what}: the path is not valid UTF-8")))?
        .to_string();
    if text.is_empty() {
        return Err(located(lua, format!("{what}: the path is empty")));
    }
    if text.contains('\0') {
        return Err(located(lua, format!("{what}: the path has a null byte")));
    }
    let path = PathBuf::from(&text);
    if path.is_absolute() {
        return Ok(path);
    }
    if shared.serving {
        return Err(located(
            lua,
            format!(
                "{what}: '{text}' is not absolute; a server script has no current directory, so join it to paneflow.fs.home_dir() or paneflow.fs.script_dir()"
            ),
        ));
    }
    std::path::absolute(&path).map_err(|error| located(lua, format!("{what}: {text}: {error}")))
}

fn named<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn exists(path: &Path) -> io::Result<bool> {
    named(path, path.try_exists())
}

#[cfg(unix)]
fn is_executable(_path: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(path: &Path, metadata: &fs::Metadata) -> bool {
    const USUAL: &str = ".COM;.EXE;.BAT;.CMD";
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    let accepted = std::env::var("PATHEXT").unwrap_or_else(|_| USUAL.to_string());
    metadata.is_file()
        && accepted
            .split(';')
            .filter_map(|entry| entry.trim().strip_prefix('.'))
            .any(|entry| entry.eq_ignore_ascii_case(extension))
}

fn stat(path: &Path, follow: bool) -> io::Result<Stat> {
    let read = if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };
    let metadata = named(path, read)?;
    let mtime =
        metadata
            .modified()
            .ok()
            .map(|modified| match modified.duration_since(UNIX_EPOCH) {
                Ok(since) => since.as_secs_f64(),
                Err(before) => -before.duration().as_secs_f64(),
            });
    Ok(Stat {
        kind: Kind::of(metadata.file_type()),
        size: metadata.len(),
        mtime,
        executable: is_executable(path, &metadata),
    })
}

fn list(path: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in named(path, fs::read_dir(path))? {
        let entry = named(path, entry)?;
        if entries.len() >= MAX_LIST_ENTRIES {
            return Err(io::Error::other(format!(
                "{} holds more than {MAX_LIST_ENTRIES} entries",
                path.display()
            )));
        }
        let own = Kind::of(named(&entry.path(), entry.file_type())?);
        let kind = if own == Kind::Link {
            fs::metadata(entry.path()).map_or(Kind::Link, |target| Kind::of(target.file_type()))
        } else {
            own
        };
        entries.push(Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind,
            link: own == Kind::Link,
        });
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

fn without_verbatim_prefix(path: &Path) -> String {
    let text = path.to_string_lossy();
    if !cfg!(windows) {
        return text.into_owned();
    }
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => text.into_owned(),
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = named(path, fs::File::open(path))?;
    let mut bytes = Vec::new();
    named(path, file.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes))?;
    if bytes.len() as u64 > MAX_READ_BYTES {
        return Err(io::Error::other(format!(
            "{} is larger than {} MiB, the most paneflow.fs.read returns",
            path.display(),
            MAX_READ_BYTES / (1024 * 1024)
        )));
    }
    Ok(bytes)
}

struct Temporary(Option<PathBuf>);

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(windows)]
fn check_writable(_target: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    if metadata.permissions().readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn check_writable(target: &Path, _metadata: &fs::Metadata) -> io::Result<()> {
    OpenOptions::new().write(true).open(target).map(drop)
}

#[cfg(windows)]
fn replace(staged: &Path, target: &Path) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LONGEST_PAUSE: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + BUSY_PATIENCE;
    let mut pause = Duration::from_millis(1);
    loop {
        match fs::rename(staged, target) {
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(ACCESS_DENIED | SHARING_VIOLATION)
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(pause);
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
            other => return other,
        }
    }
}

#[cfg(not(windows))]
fn replace(staged: &Path, target: &Path) -> io::Result<()> {
    fs::rename(staged, target)
}

fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let target = paneflow_home::resolve_write_target(path)?;
    let existing = match fs::metadata(&target) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return named(path, Err(error)),
    };
    if let Some(metadata) = &existing {
        if metadata.is_dir() {
            return Err(io::Error::other(format!(
                "{} is a directory",
                path.display()
            )));
        }
        if !metadata.is_file() {
            let mut opened = named(path, OpenOptions::new().write(true).open(&target))?;
            return named(path, opened.write_all(contents));
        }
        named(path, check_writable(&target, metadata))?;
    }
    let name = target.file_name().unwrap_or_default();
    let staged = target.with_file_name(paneflow_home::temporary_name_for(name));
    let mut file = named(
        path,
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged),
    )?;
    let mut temporary = Temporary(Some(staged.clone()));
    named(path, file.write_all(contents))?;
    if let Some(metadata) = existing {
        named(path, file.set_permissions(metadata.permissions()))?;
    }
    named(path, file.sync_all())?;
    drop(file);
    named(path, replace(&staged, &target))?;
    temporary.0 = None;
    Ok(())
}

fn make_directory(path: &Path, exclusive: bool) -> io::Result<()> {
    if !exclusive {
        return named(path, fs::create_dir_all(path));
    }
    if let Some(parent) = path.parent() {
        named(parent, fs::create_dir_all(parent))?;
    }
    named(path, fs::create_dir(path))
}

#[cfg(unix)]
fn link(target: &str, path: &Path) -> io::Result<()> {
    named(path, std::os::unix::fs::symlink(target, path))
}

#[cfg(windows)]
fn link(target: &str, path: &Path) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    const PRIVILEGE_NOT_HELD: i32 = 1314;
    let target = &target.replace('/', "\\");
    let from = path.parent().unwrap_or(path).join(target);
    let directory = fs::metadata(&from).is_ok_and(|metadata| metadata.is_dir());
    let made = if directory {
        symlink_dir(target, path)
    } else {
        symlink_file(target, path)
    };
    match made {
        Err(error) if directory && error.raw_os_error() == Some(PRIVILEGE_NOT_HELD) => {
            named(path, junction::create(&std::path::absolute(&from)?, path))
        }
        other => named(path, other),
    }
}

fn remove(path: &Path) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return named(path, Err(error)),
    };
    let removed = if metadata.is_dir() {
        fs::remove_dir(path)
    } else {
        match fs::remove_file(path) {
            Err(_) if cfg!(windows) && metadata.is_symlink() => fs::remove_dir(path),
            other => other,
        }
    };
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        other => named(path, other).map(|()| true),
    }
}

fn stat_table(lua: &Lua, stat: &Stat) -> mlua::Result<LuaValue> {
    let table = lua.create_table()?;
    table.set("kind", stat.kind.name())?;
    table.set("size", stat.size)?;
    table.set("mtime", stat.mtime)?;
    table.set("executable", stat.executable)?;
    Ok(LuaValue::Table(table))
}

fn entries_table(lua: &Lua, entries: &[Entry]) -> mlua::Result<LuaValue> {
    let rows = lua.create_table_with_capacity(entries.len(), 0)?;
    for (index, entry) in entries.iter().enumerate() {
        let row = lua.create_table()?;
        row.set("name", entry.name.as_str())?;
        row.set("kind", entry.kind.name())?;
        row.set("link", entry.link)?;
        rows.raw_set(index + 1, row)?;
    }
    rows.set_metatable(Some(lua.array_metatable()))?;
    Ok(LuaValue::Table(rows))
}

struct Installer<'a> {
    lua: &'a Lua,
    guard: &'a Function,
    table: &'a Table,
}

impl Installer<'_> {
    fn add<A, W, T, P>(
        &self,
        name: &str,
        what: &'static str,
        arguments: A,
        work: W,
        present: P,
    ) -> mlua::Result<()>
    where
        A: Fn(&Lua, &Shared, LuaValue, LuaValue) -> mlua::Result<(PathBuf, Extra)> + Copy + 'static,
        W: Fn(&Path, &Extra) -> io::Result<T> + Copy + Send + 'static,
        T: Send + 'static,
        P: Fn(&Lua, T) -> mlua::Result<LuaValue> + Copy + 'static,
    {
        let function = self.lua.create_async_function(
            move |lua: Lua, (first, second): (LuaValue, LuaValue)| async move {
                let shared = shared(&lua)?;
                let (path, extra) = arguments(&lua, &shared, first, second)?;
                match off_thread(&shared, move || work(&path, &extra)).await {
                    Ok(value) => Ok::<MultiValue, mlua::Error>(one(present(&lua, value)?)),
                    Err(message) => nil_and(&lua, message),
                }
            },
        )?;
        self.table
            .set(name, crate::guard::guarded(self.guard, what, function)?)
    }
}

#[derive(Default)]
struct Extra {
    flag: bool,
    bytes: Vec<u8>,
    target: String,
}

fn script_dir(lua: &Lua, shared: &Shared) -> Option<PathBuf> {
    let source = crate::error::caller_source(lua)?;
    let file = PathBuf::from(source.strip_prefix('@')?);
    let file = match &shared.config_root {
        Some(root) => root.join(file),
        None => file,
    };
    let file = std::path::absolute(file).ok()?;
    file.parent().map(Path::to_path_buf)
}

pub(crate) fn install_script_dir(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    let script_dir = lua.create_function(|lua, ()| match script_dir(lua, &*shared(lua)?) {
        Some(dir) => Ok(one(LuaValue::String(
            lua.create_string(without_verbatim_prefix(&dir))?,
        ))),
        None => nil_and(lua, "this script was not read from a file"),
    })?;
    paneflow.get::<Table>("fs")?.set("script_dir", script_dir)
}

pub(crate) fn install(lua: &Lua, paneflow: &Table, guard: &Function) -> mlua::Result<()> {
    let table = lua.create_table()?;
    let installer = Installer {
        lua,
        guard,
        table: &table,
    };
    installer.add(
        "exists",
        "paneflow.fs.exists",
        |lua, shared, path, _| {
            let path = path_argument(lua, shared, "paneflow.fs.exists", &path)?;
            Ok((path, Extra::default()))
        },
        |path, _| exists(path),
        |_, found| Ok(LuaValue::Boolean(found)),
    )?;
    installer.add(
        "stat",
        "paneflow.fs.stat",
        |lua, shared, path, given| {
            const WHAT: &str = "paneflow.fs.stat";
            let path = path_argument(lua, shared, WHAT, &path)?;
            let given = options::table(lua, WHAT, given, &["follow"])?;
            let given = given.filter(|given| {
                given
                    .get::<LuaValue>("follow")
                    .is_ok_and(|follow| !follow.is_nil())
            });
            let flag = given.is_none() || options::flag(lua, WHAT, given.as_ref(), "follow")?;
            Ok((
                path,
                Extra {
                    flag,
                    ..Extra::default()
                },
            ))
        },
        |path, extra| stat(path, extra.flag),
        |lua, found| stat_table(lua, &found),
    )?;
    installer.add(
        "list",
        "paneflow.fs.list",
        |lua, shared, path, _| {
            let path = path_argument(lua, shared, "paneflow.fs.list", &path)?;
            Ok((path, Extra::default()))
        },
        |path, _| list(path),
        |lua, entries| entries_table(lua, &entries),
    )?;
    installer.add(
        "realpath",
        "paneflow.fs.realpath",
        |lua, shared, path, _| {
            let path = path_argument(lua, shared, "paneflow.fs.realpath", &path)?;
            Ok((path, Extra::default()))
        },
        |path, _| named(path, fs::canonicalize(path)).map(|real| without_verbatim_prefix(&real)),
        |lua, real| Ok(LuaValue::String(lua.create_string(real)?)),
    )?;
    installer.add(
        "read",
        "paneflow.fs.read",
        |lua, shared, path, _| {
            let path = path_argument(lua, shared, "paneflow.fs.read", &path)?;
            Ok((path, Extra::default()))
        },
        |path, _| read(path),
        |lua, bytes| Ok(LuaValue::String(lua.create_string(bytes)?)),
    )?;
    installer.add(
        "write",
        "paneflow.fs.write",
        |lua, shared, path, contents| {
            const WHAT: &str = "paneflow.fs.write";
            let path = path_argument(lua, shared, WHAT, &path)?;
            let LuaValue::String(contents) = contents else {
                return Err(located(
                    lua,
                    format!(
                        "{WHAT}: the contents must be a string, not a {}",
                        contents.type_name()
                    ),
                ));
            };
            let bytes = contents.as_bytes().to_vec();
            Ok((
                path,
                Extra {
                    bytes,
                    ..Extra::default()
                },
            ))
        },
        |path, extra| write(path, &extra.bytes),
        |_, ()| Ok(LuaValue::Boolean(true)),
    )?;
    installer.add(
        "mkdir",
        "paneflow.fs.mkdir",
        |lua, shared, path, given| {
            const WHAT: &str = "paneflow.fs.mkdir";
            let path = path_argument(lua, shared, WHAT, &path)?;
            let given = options::table(lua, WHAT, given, &["exclusive"])?;
            let flag = options::flag(lua, WHAT, given.as_ref(), "exclusive")?;
            Ok((
                path,
                Extra {
                    flag,
                    ..Extra::default()
                },
            ))
        },
        |path, extra| make_directory(path, extra.flag),
        |_, ()| Ok(LuaValue::Boolean(true)),
    )?;
    installer.add(
        "symlink",
        "paneflow.fs.symlink",
        |lua, shared, target, path| {
            const WHAT: &str = "paneflow.fs.symlink";
            let path = path_argument(lua, shared, WHAT, &path)?;
            let LuaValue::String(target) = target else {
                return Err(located(
                    lua,
                    format!(
                        "{WHAT}: the target must be a string, not a {}",
                        target.type_name()
                    ),
                ));
            };
            let target = target.to_string_lossy();
            if target.is_empty() || target.contains('\0') {
                return Err(located(lua, format!("{WHAT}: the target is not a path")));
            }
            Ok((
                path,
                Extra {
                    target,
                    ..Extra::default()
                },
            ))
        },
        |path, extra| link(&extra.target, path),
        |_, ()| Ok(LuaValue::Boolean(true)),
    )?;
    installer.add(
        "remove",
        "paneflow.fs.remove",
        |lua, shared, path, _| {
            let path = path_argument(lua, shared, "paneflow.fs.remove", &path)?;
            Ok((path, Extra::default()))
        },
        |path, _| remove(path),
        |_, removed| Ok(LuaValue::Boolean(removed)),
    )?;
    table.set(
        "home_dir",
        lua.create_function(|lua, ()| {
            match std::env::home_dir().filter(|home| home.is_absolute()) {
                Some(home) => Ok(one(LuaValue::String(
                    lua.create_string(home.to_string_lossy().as_ref())?,
                ))),
                None => nil_and(lua, "the user's home directory is unknown"),
            }
        })?,
    )?;
    paneflow.set("fs", table)
}
