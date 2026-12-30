use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use paneflow_host::SessionHost;

#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub const STOPPED_ON_REQUEST: i32 = 143;
#[cfg(windows)]
pub const STOPPED_ON_REQUEST: i32 = crate::EXIT_OK;

const NOTIFY_SOCKET: &str = "NOTIFY_SOCKET";

const SUPERVISOR_ENV: &[&str] = &[
    NOTIFY_SOCKET,
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LISTEN_FDNAMES",
    "LISTEN_FDS",
    "LISTEN_PID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "SYSTEMD_EXEC_PID",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
];

static ASKED_TO_STOP: AtomicBool = AtomicBool::new(false);

pub struct Supervisor {
    notify: Option<OsString>,
}

impl Supervisor {
    pub fn take() -> Self {
        let notify = std::env::var_os(NOTIFY_SOCKET);
        for name in SUPERVISOR_ENV {
            unsafe { std::env::remove_var(name) };
        }
        Self { notify }
    }

    pub fn tell_ready(&self) {
        if let Some(socket) = &self.notify
            && let Err(error) = notify(socket, b"READY=1")
        {
            log::warn!("paneflow-server: cannot tell systemd that the server is ready: {error}");
        }
    }
}

#[cfg(unix)]
fn notify(socket: &std::ffi::OsStr, message: &[u8]) -> io::Result<()> {
    let sender = std::os::unix::net::UnixDatagram::unbound()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::linux::net::SocketAddrExt as _;
        use std::os::unix::ffi::OsStrExt as _;
        if let Some(name) = socket.as_bytes().strip_prefix(b"@") {
            let address = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
            return sender.send_to_addr(message, &address).map(|_| ());
        }
    }
    sender.send_to(message, socket).map(|_| ())
}

#[cfg(not(unix))]
fn notify(_socket: &std::ffi::OsStr, _message: &[u8]) -> io::Result<()> {
    Ok(())
}

fn restoring_mark(home: &Path) -> PathBuf {
    paneflow_home::host_dir_in(home).join("restoring")
}

pub fn begin_restoring(home: &Path) -> bool {
    let mark = restoring_mark(home);
    if mark.exists() {
        log::warn!(
            "paneflow-server: the last start ended while it restored the saved programs, so they are kept but not started this time"
        );
        return false;
    }
    if let Err(error) = std::fs::write(&mark, b"") {
        log::warn!("paneflow-server: cannot write {}: {error}", mark.display());
    }
    true
}

pub fn end_restoring(home: &Path) {
    let mark = restoring_mark(home);
    match std::fs::remove_file(&mark) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            log::warn!("paneflow-server: cannot remove {}: {error}", mark.display());
        }
        _ => {}
    }
}

pub fn was_asked_to_stop() -> bool {
    ASKED_TO_STOP.load(Ordering::Acquire)
}

#[cfg(unix)]
static STOP_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn pass_on_the_request(_signal: libc::c_int) {
    ASKED_TO_STOP.store(true, Ordering::Release);
    let pipe = STOP_PIPE.load(Ordering::Acquire);
    unsafe { libc::write(pipe, [0_u8].as_ptr().cast(), 1) };
}

#[cfg(unix)]
pub fn stop_when_asked(host: &Arc<SessionHost>, shutdown: &Arc<AtomicBool>) -> io::Result<()> {
    use std::io::Read as _;
    use std::os::fd::IntoRawFd as _;
    let (mut reader, writer) = io::pipe()?;
    STOP_PIPE.store(writer.into_raw_fd(), Ordering::Release);
    paneflow_host::server::end_once(Arc::clone(host), Arc::clone(shutdown), move || {
        let _ = reader.read_exact(&mut [0]);
    })?;
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = pass_on_the_request as extern "C" fn(libc::c_int) as usize;
    action.sa_flags = libc::SA_RESTART;
    if unsafe { libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
pub fn stop_when_asked(host: &Arc<SessionHost>, shutdown: &Arc<AtomicBool>) -> io::Result<()> {
    use std::io::Read as _;
    paneflow_host::server::end_once(Arc::clone(host), Arc::clone(shutdown), || {
        let _ = io::stdin().read_exact(&mut [0]);
        ASKED_TO_STOP.store(true, Ordering::Release);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_after_one_that_ended_while_restoring_starts_no_saved_program() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(paneflow_home::host_dir_in(home.path())).unwrap();

        assert!(begin_restoring(home.path()));
        assert!(!begin_restoring(home.path()));
        end_restoring(home.path());
        assert!(begin_restoring(home.path()));
    }

    #[cfg(unix)]
    #[test]
    fn the_supervisor_hears_that_the_server_is_ready() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notify");
        let listener = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        Supervisor {
            notify: Some(path.into()),
        }
        .tell_ready();
        let mut heard = [0; 32];
        let length = listener.recv(&mut heard).unwrap();
        assert_eq!(&heard[..length], b"READY=1");
    }
}
