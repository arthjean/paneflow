use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT, PIPE_TYPE_BYTE,
};

pub struct WatchedShare {
    name: String,
    visits: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl WatchedShare {
    pub fn open() -> Self {
        Self::watching(None)
    }

    pub fn with_child(name: &str) -> Self {
        Self::watching(Some(name))
    }

    fn watching(child: Option<&str>) -> Self {
        static OPENED: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "paneflow-share-{}-{}",
            std::process::id(),
            OPENED.fetch_add(1, Ordering::Relaxed)
        );
        let local = format!(r"\\.\pipe\{name}");
        let child = child.map(|child| listen(&format!(r"{local}\{child}")));
        let name = if child.is_some() {
            format!("{name}/ready")
        } else {
            name
        };
        let root = listen(&format!(r"\\.\pipe\{}", name.replace('/', r"\")));
        let visits = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let (seen, ended) = (Arc::clone(&visits), Arc::clone(&closed));
        let watcher = std::thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                for pipe in std::iter::once(&root).chain(child.as_ref()) {
                    if a_client_came_to(pipe) {
                        seen.fetch_add(1, Ordering::Relaxed);
                        unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            name,
            visits,
            closed,
            watcher: Some(watcher),
        }
    }

    pub fn path(&self) -> String {
        format!("//127.0.0.1/pipe/{}", self.name)
    }

    pub fn visits(&self) -> usize {
        self.visits.load(Ordering::Relaxed)
    }

    pub fn visits_during(&self, run: impl FnOnce()) -> usize {
        std::thread::sleep(Duration::from_millis(50));
        let before = self.visits();
        run();
        std::thread::sleep(Duration::from_millis(50));
        self.visits() - before
    }

    pub fn this_computer_serves_it(&self) -> bool {
        self.visits_during(|| {
            let _ = std::fs::File::open(self.path());
        }) > 0
    }
}

impl Drop for WatchedShare {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(watcher) = self.watcher.take() {
            watcher.join().expect("share watcher");
        }
    }
}

fn listen(local: &str) -> OwnedHandle {
    let local: Vec<_> = std::ffi::OsStr::new(local)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let pipe = unsafe {
        CreateNamedPipeW(
            local.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_NOWAIT,
            1,
            4096,
            4096,
            0,
            std::ptr::null(),
        )
    };
    assert_ne!(
        pipe,
        INVALID_HANDLE_VALUE,
        "{}",
        std::io::Error::last_os_error()
    );
    unsafe { OwnedHandle::from_raw_handle(pipe) }
}

fn a_client_came_to(pipe: &OwnedHandle) -> bool {
    unsafe {
        ConnectNamedPipe(pipe.as_raw_handle(), std::ptr::null_mut()) != 0
            || [ERROR_PIPE_CONNECTED, ERROR_NO_DATA].contains(&GetLastError())
    }
}
