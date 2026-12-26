use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use notify::event::{CreateKind, Flag, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventHandler, EventKind, RecursiveMode, Watcher, WatcherKind};
use windows_sys::Win32::Foundation::{ERROR_NOTIFY_ENUM_DIR, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME,
    FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE, FILE_READ_ATTRIBUTES,
    ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, CreateIoCompletionPort, GetOverlappedResult, GetQueuedCompletionStatus, OVERLAPPED,
    PostQueuedCompletionStatus,
};
use windows_sys::Win32::System::Threading::INFINITE;

const CONTROL: usize = 0;
const BUFFER_WORDS: usize = 8 * 1024;
const CHANGES: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
    | FILE_NOTIFY_CHANGE_DIR_NAME
    | FILE_NOTIFY_CHANGE_ATTRIBUTES
    | FILE_NOTIFY_CHANGE_SIZE
    | FILE_NOTIFY_CHANGE_LAST_WRITE
    | FILE_NOTIFY_CHANGE_CREATION
    | FILE_NOTIFY_CHANGE_SECURITY;

enum Change {
    Watch(PathBuf, RecursiveMode, Sender<notify::Result<()>>),
    Unwatch(PathBuf, Sender<notify::Result<()>>),
    Stop,
}

pub(crate) struct DirectoryWatcher {
    port: OwnedHandle,
    changes: Sender<Change>,
}

impl DirectoryWatcher {
    fn send(&self, change: Change) -> notify::Result<()> {
        self.changes
            .send(change)
            .map_err(|_| notify::Error::generic("the file watcher stopped"))?;
        let woke = unsafe {
            PostQueuedCompletionStatus(self.port.as_raw_handle(), 0, CONTROL, std::ptr::null())
        };
        if woke == 0 {
            return Err(notify::Error::io(io::Error::last_os_error()));
        }
        Ok(())
    }

    fn request(
        &self,
        change: impl FnOnce(Sender<notify::Result<()>>) -> Change,
    ) -> notify::Result<()> {
        let (reply, result) = mpsc::channel();
        self.send(change(reply))?;
        result
            .recv()
            .map_err(|_| notify::Error::generic("the file watcher stopped"))?
    }
}

impl Watcher for DirectoryWatcher {
    fn new<F: EventHandler>(handler: F, _: notify::Config) -> notify::Result<Self> {
        let port =
            unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return Err(notify::Error::io(io::Error::last_os_error()));
        }
        let port = unsafe { OwnedHandle::from_raw_handle(port) };
        let worker_port = port.try_clone().map_err(notify::Error::io)?;
        let (changes, pending) = mpsc::channel();
        std::thread::Builder::new()
            .name("paneflow-directory-watch".to_owned())
            .spawn(move || run(worker_port, pending, handler))
            .map_err(notify::Error::io)?;
        Ok(Self { port, changes })
    }

    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        let path = std::path::absolute(path).map_err(notify::Error::io)?;
        self.request(|reply| Change::Watch(path, mode, reply))
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        let path = std::path::absolute(path).map_err(notify::Error::io)?;
        self.request(|reply| Change::Unwatch(path, reply))
    }

    fn kind() -> WatcherKind {
        WatcherKind::ReadDirectoryChangesWatcher
    }
}

impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        let _ = self.send(Change::Stop);
    }
}

struct Read {
    folder: File,
    source: PathBuf,
    recursive: bool,
    stopping: bool,
    pending: bool,
    io: OVERLAPPED,
    buffer: [u32; BUFFER_WORDS],
}

impl Read {
    fn start(
        port: HANDLE,
        key: usize,
        source: PathBuf,
        mode: RecursiveMode,
    ) -> io::Result<Box<Self>> {
        let _shares =
            paneflow_git::shares::refuse_indirect_shares(&source).map_err(io::Error::other)?;
        let folder = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(&source)?;
        if !folder.metadata()?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "watch source is not a directory",
            ));
        }
        if unsafe { CreateIoCompletionPort(folder.as_raw_handle(), port, key, 0) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut read = Box::new(Self {
            folder,
            source,
            recursive: mode == RecursiveMode::Recursive,
            stopping: false,
            pending: false,
            io: unsafe { std::mem::zeroed() },
            buffer: [0; BUFFER_WORDS],
        });
        read.issue()?;
        Ok(read)
    }

    fn issue(&mut self) -> io::Result<()> {
        self.io = unsafe { std::mem::zeroed() };
        let queued = unsafe {
            ReadDirectoryChangesW(
                self.folder.as_raw_handle(),
                self.buffer.as_mut_ptr().cast(),
                (BUFFER_WORDS * size_of::<u32>()) as u32,
                i32::from(self.recursive),
                CHANGES,
                std::ptr::null_mut(),
                &raw mut self.io,
                None,
            )
        };
        if queued == 0 {
            return Err(io::Error::last_os_error());
        }
        self.pending = true;
        Ok(())
    }

    fn cancel(&mut self) {
        self.stopping = true;
        unsafe { CancelIoEx(self.folder.as_raw_handle(), &raw const self.io) };
    }

    fn emit(&self, count: u32, handler: &mut impl EventHandler) {
        let size = count as usize;
        if size == 0 || size > size_of_val(&self.buffer) {
            self.rescan(handler);
            return;
        }
        let bytes = unsafe { std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), size) };
        match events_in(&self.source, bytes) {
            Some(events) => {
                for event in events {
                    handler.handle_event(Ok(event));
                }
            }
            None => self.rescan(handler),
        }
    }

    fn rescan(&self, handler: &mut impl EventHandler) {
        handler.handle_event(Ok(Event::new(EventKind::Other)
            .add_path(self.source.clone())
            .set_flag(Flag::Rescan)));
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        if self.pending {
            self.cancel();
            let mut count = 0;
            unsafe {
                GetOverlappedResult(
                    self.folder.as_raw_handle(),
                    &raw const self.io,
                    &mut count,
                    1,
                )
            };
        }
    }
}

fn run(port: OwnedHandle, pending: Receiver<Change>, mut handler: impl EventHandler) {
    let mut reads: HashMap<usize, Box<Read>> = HashMap::new();
    let mut next = 1;
    let mut stopping = false;
    while !stopping || !reads.is_empty() {
        let (mut count, mut key, mut info) = (0, CONTROL, std::ptr::null_mut());
        let ok = unsafe {
            GetQueuedCompletionStatus(
                port.as_raw_handle(),
                &mut count,
                &mut key,
                &mut info,
                INFINITE,
            )
        } != 0;
        if key == CONTROL && ok {
            for change in pending.try_iter() {
                match change {
                    Change::Watch(path, mode, reply) => {
                        if let Some(read) =
                            reads.values_mut().find(|r| r.source == path && !r.stopping)
                        {
                            read.cancel();
                        }
                        let result = Read::start(port.as_raw_handle(), next, path, mode)
                            .map(|read| {
                                reads.insert(next, read);
                                next += 1;
                            })
                            .map_err(notify::Error::io);
                        let _ = reply.send(result);
                    }
                    Change::Unwatch(path, reply) => {
                        let result = reads
                            .values_mut()
                            .find(|r| r.source == path && !r.stopping)
                            .map(|read| read.cancel())
                            .ok_or_else(notify::Error::watch_not_found);
                        let _ = reply.send(result);
                    }
                    Change::Stop => {
                        stopping = true;
                        for read in reads.values_mut() {
                            read.cancel();
                        }
                    }
                }
            }
            continue;
        }
        let error = (!ok).then(io::Error::last_os_error);
        let Some(mut read) = reads.remove(&key) else {
            if let Some(error) = error {
                handler.handle_event(Err(notify::Error::io(error)));
            }
            continue;
        };
        read.pending = false;
        if read.stopping {
            continue;
        }
        match error {
            None => read.emit(count, &mut handler),
            Some(error) if error.raw_os_error() == Some(ERROR_NOTIFY_ENUM_DIR.cast_signed()) => {
                read.rescan(&mut handler);
            }
            Some(error) => {
                handler.handle_event(Err(notify::Error::io(error).add_path(read.source.clone())));
                continue;
            }
        }
        match read.issue() {
            Ok(()) => {
                reads.insert(key, read);
            }
            Err(error) => {
                handler.handle_event(Err(notify::Error::io(error).add_path(read.source.clone())))
            }
        }
    }
}

fn events_in(root: &Path, mut bytes: &[u8]) -> Option<Vec<Event>> {
    let mut events = Vec::new();
    loop {
        let next = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let action = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?);
        let size = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) as usize;
        let end = 12_usize.checked_add(size)?;
        let (units, trailing) = bytes.get(12..end)?.as_chunks();
        if units.is_empty() || !trailing.is_empty() {
            return None;
        }
        let name: Vec<_> = units.iter().copied().map(u16::from_le_bytes).collect();
        let kind = match action {
            FILE_ACTION_ADDED => EventKind::Create(CreateKind::Any),
            FILE_ACTION_REMOVED => EventKind::Remove(RemoveKind::Any),
            FILE_ACTION_MODIFIED => EventKind::Modify(ModifyKind::Any),
            FILE_ACTION_RENAMED_OLD_NAME => EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            FILE_ACTION_RENAMED_NEW_NAME => EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            _ => EventKind::Other,
        };
        events.push(Event::new(kind).add_path(root.join(OsString::from_wide(&name))));
        if next == 0 {
            return Some(events);
        }
        if next < end {
            return None;
        }
        bytes = bytes.get(next..)?;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn the_watcher_reports_changes_in_the_directory_of_a_local_link() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        std::fs::create_dir(&source).unwrap();
        let link = folder.path().join("link");
        std::os::windows::fs::symlink_dir(&source, &link).unwrap();
        let (send, receive) = mpsc::channel();
        let mut watcher = DirectoryWatcher::new(send, notify::Config::default()).unwrap();
        watcher.watch(&link, RecursiveMode::NonRecursive).unwrap();

        std::fs::write(source.join("file.txt"), b"content").unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let event = receive
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .unwrap()
                .unwrap();
            if event.paths.contains(&link.join("file.txt")) {
                break;
            }
        }
        watcher.unwatch(&link).unwrap();
    }

    #[test]
    fn a_directory_watch_opens_no_share_when_a_local_path_leads_there() {
        let share = paneflow_git::fixture::WatchedShare::open();
        assert!(share.this_computer_serves_it());
        let data = std::env::var_os("ProgramData").unwrap();
        let folder = tempfile::tempdir_in(data).unwrap();
        let link = folder.path().join("link");
        std::os::windows::fs::symlink_file(share.path().replace('/', r"\"), &link).unwrap();
        let (send, _receive) = mpsc::channel();
        let mut watcher = DirectoryWatcher::new(send, notify::Config::default()).unwrap();
        let visits = share.visits_during(|| {
            assert!(watcher.watch(&link, RecursiveMode::NonRecursive).is_err());
        });
        assert_eq!(visits, 0, "watching a local path opened a share");
    }
}
