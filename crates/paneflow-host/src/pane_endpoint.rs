use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(unix)]
use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{Listener, Stream};
use paneflow_api::Principal;
use paneflow_wire::Duplex;

use crate::server::ConnectionGuard;

pub const CONNECTIONS_PER_PANE_ENDPOINT: usize = 16;

const PANE_ENDPOINT_LABEL: &str = "host";

const PREVIOUS_CLOSE_DEADLINE: Duration = Duration::from_secs(10);

pub type LaunchId = u64;

pub type ServeConnection = Arc<dyn Fn(Duplex, Principal) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneIdentity {
    pub session: String,
    pub workspace: Option<String>,
}

impl PaneIdentity {
    pub fn principal(&self) -> Principal {
        Principal::Pane {
            session: self.session.clone(),
            workspace: self.workspace.clone(),
        }
    }
}

#[derive(Default)]
struct PaneShutdown {
    raised: AtomicBool,
    #[cfg(windows)]
    pipe_accept: crate::server::pipe_accept::PipeAccept,
}

pub struct PaneListener {
    endpoint: PathBuf,
    identity: PaneIdentity,
    shutdown: Arc<PaneShutdown>,
    thread: Option<JoinHandle<()>>,
    _dir: Option<PaneDir>,
}

struct PaneDir(PathBuf);

impl PaneDir {
    fn create(dir: &Path) -> io::Result<Self> {
        if let Some(panes) = dir.parent() {
            paneflow_home::create_private_dir_all(panes)?;
        }
        let mut exclusive = std::fs::DirBuilder::new();
        exclusive.recursive(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            exclusive.mode(0o700);
        }
        let already_exists = |created: &io::Result<()>| matches!(created, Err(error) if error.kind() == io::ErrorKind::AlreadyExists);
        let mut created = exclusive.create(dir);
        while already_exists(&created) && std::fs::remove_dir(dir).is_ok() {
            created = exclusive.create(dir);
        }
        created.map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                io::Error::new(
                    error.kind(),
                    format!(
                        "{} is left from an earlier run of this pane and Paneflow cannot delete it; \
                         make its contents writable, delete it, then restart the pane",
                        dir.display()
                    ),
                )
            } else {
                error
            }
        })?;
        Ok(Self(dir.to_path_buf()))
    }
}

impl Drop for PaneDir {
    fn drop(&mut self) {
        remove_dir(&self.0);
    }
}

impl PaneListener {
    pub fn open(home: &Path, identity: PaneIdentity, serve: ServeConnection) -> io::Result<Self> {
        let endpoint = paneflow_home::pane_endpoint_path(home, &identity.session);
        Self::open_at(endpoint, identity, serve)
    }

    fn open_at(
        endpoint: PathBuf,
        identity: PaneIdentity,
        serve: ServeConnection,
    ) -> io::Result<Self> {
        refuse_unusable(&endpoint, &identity.session)?;
        let dir = pane_dir_of(&endpoint).map(PaneDir::create).transpose()?;
        let listener = bind_pane_endpoint(&identity.session, &endpoint)?;
        let shutdown = Arc::new(PaneShutdown::default());
        let flag = Arc::clone(&shutdown);
        let principal = identity.principal();
        let retired = endpoint.clone();
        let thread = std::thread::Builder::new()
            .name("paneflow-pane-accept".into())
            .spawn(move || {
                #[cfg(windows)]
                let _running = flag.pipe_accept.enter();
                #[cfg(windows)]
                let mut open_pipes = crate::server::open_pipes::OpenPipes::default();
                accept_pane_connections(
                    &listener,
                    &flag,
                    &principal,
                    &serve,
                    #[cfg(windows)]
                    &mut open_pipes,
                );
                crate::server::retire_listener(listener, &retired);
                #[cfg(windows)]
                open_pipes.close();
            })?;
        log::debug!(
            "paneflow: the endpoint of sandboxed pane {} listens on {}",
            identity.session,
            endpoint.display()
        );
        Ok(Self {
            endpoint,
            identity,
            shutdown,
            thread: Some(thread),
            _dir: dir,
        })
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub fn identity(&self) -> &PaneIdentity {
        &self.identity
    }

    fn endpoint_present(&self) -> bool {
        cfg!(windows) || self.endpoint.exists()
    }
}

impl Drop for PaneListener {
    fn drop(&mut self) {
        self.shutdown.raised.store(true, Ordering::Release);
        #[cfg(windows)]
        self.shutdown.pipe_accept.stop_after_shutdown_is_raised();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        log::debug!(
            "paneflow: closed the endpoint {} of pane {}",
            self.endpoint.display(),
            self.identity.session
        );
    }
}

#[cfg(unix)]
const ACCEPT_POLL: std::time::Duration = std::time::Duration::from_millis(200);

#[cfg(unix)]
fn next_stream(listener: &Listener, shutdown: &PaneShutdown) -> Option<io::Result<Stream>> {
    use interprocess::local_socket::ListenerNonblockingMode;
    use std::os::fd::{AsFd, AsRawFd};
    if let Err(error) = listener.set_nonblocking(ListenerNonblockingMode::Accept) {
        return Some(Err(error));
    }
    let Listener::UdSocket(socket) = listener;
    loop {
        if shutdown.raised.load(Ordering::Acquire) {
            return None;
        }
        let mut pollfd = libc::pollfd {
            fd: socket.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout = libc::c_int::try_from(ACCEPT_POLL.as_millis()).unwrap_or(libc::c_int::MAX);
        if unsafe { libc::poll(&mut pollfd, 1, timeout) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Some(Err(error));
            }
            continue;
        }
        match listener.accept() {
            Ok(stream) => {
                return Some(stream.set_nonblocking(false).map(|()| stream));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Some(Err(error)),
        }
    }
}

#[cfg(windows)]
fn next_stream(listener: &Listener, shutdown: &PaneShutdown) -> Option<io::Result<Stream>> {
    if shutdown.raised.load(Ordering::Acquire) {
        return None;
    }
    let accepted = shutdown.pipe_accept.accept(listener);
    if shutdown.raised.load(Ordering::Acquire) {
        return None;
    }
    Some(accepted)
}

fn accept_pane_connections(
    listener: &Listener,
    shutdown: &PaneShutdown,
    principal: &Principal,
    serve: &ServeConnection,
    #[cfg(windows)] open_pipes: &mut crate::server::open_pipes::OpenPipes,
) {
    let active = Arc::new(AtomicUsize::new(0));
    while let Some(connection) = next_stream(listener, shutdown) {
        let stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                log::warn!("paneflow: a pane endpoint accept failed: {error}");
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
        };
        #[cfg(unix)]
        if let Err(refusal) = crate::server::admitted_account(&stream, false) {
            log::warn!("paneflow: a pane endpoint refused a connection: {refusal}");
            continue;
        }
        let Some(guard) =
            ConnectionGuard::try_acquire(Arc::clone(&active), CONNECTIONS_PER_PANE_ENDPOINT)
        else {
            log::debug!("paneflow: a pane endpoint refused a connection over its limit");
            continue;
        };
        let connection = match Duplex::accepted(stream, Vec::new()) {
            Ok(connection) => connection,
            Err(error) => {
                log::debug!("paneflow: a pane API connection setup failed: {error}");
                continue;
            }
        };
        #[cfg(windows)]
        open_pipes.track(&connection);
        let serve = Arc::clone(serve);
        let principal = principal.clone();
        let spawned = std::thread::Builder::new()
            .name("paneflow-pane-conn".into())
            .spawn(move || {
                let _guard = guard;
                serve(connection, principal);
            });
        if let Err(error) = spawned {
            log::warn!("paneflow: cannot start a pane connection thread: {error}");
        }
    }
}

fn refuse_unusable(endpoint: &Path, session: &str) -> io::Result<()> {
    if !paneflow_home::is_pane_session_name(session) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{session:?} cannot name a pane endpoint"),
        ));
    }
    #[cfg(unix)]
    if std::os::unix::net::SocketAddr::from_pathname(endpoint).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is {} bytes, too long for a Unix socket; choose a shorter PANEFLOW_HOME",
                endpoint.display(),
                endpoint.as_os_str().len()
            ),
        ));
    }
    #[cfg(windows)]
    let _ = endpoint;
    Ok(())
}

fn pane_dir_of(endpoint: &Path) -> Option<&Path> {
    if cfg!(unix) { endpoint.parent() } else { None }
}

fn bind_pane_endpoint(session: &str, endpoint: &Path) -> io::Result<Listener> {
    #[cfg(unix)]
    {
        let _ = session;
        crate::server::bind_owner_only(endpoint, PANE_ENDPOINT_LABEL)
    }
    #[cfg(windows)]
    {
        let sddl = pane_pipe_sddl(session).map_err(io::Error::other)?;
        crate::server::bind_with_sddl(endpoint, PANE_ENDPOINT_LABEL, &sddl)
    }
}

#[cfg(windows)]
pub fn pane_pipe_sddl(session: &str) -> Result<String, String> {
    crate::server::private_pipe_sddl(
        &format!("(A;;GRGW;;;{})", paneflow_home::pane_sandbox_sid(session)),
        Some(crate::sandbox::PANE_INTEGRITY),
    )
}

struct OpenEndpoint {
    listener: PaneListener,
    launch: LaunchId,
}

#[derive(Default)]
struct Endpoints {
    open: HashMap<String, OpenEndpoint>,
    closing: HashSet<PathBuf>,
}

#[derive(Default)]
pub struct PaneEndpoints {
    state: Mutex<Endpoints>,
    closed: Condvar,
    #[cfg(test)]
    shared: Mutex<Option<PathBuf>>,
    #[cfg(test)]
    held_close: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    #[cfg(test)]
    reopen_waits: Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

struct Closing<'a> {
    owner: &'a PaneEndpoints,
    endpoint: PathBuf,
}

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.owner.lock().closing.remove(&self.endpoint);
        self.owner.closed.notify_all();
    }
}

impl PaneEndpoints {
    fn lock(&self) -> MutexGuard<'_, Endpoints> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn share_one_endpoint(&self, endpoint: PathBuf) {
        *self.shared.lock().unwrap() = Some(endpoint);
    }

    #[cfg(all(test, windows))]
    pub(crate) fn hold_next_close(
        &self,
        reopen_waits: std::sync::mpsc::Sender<()>,
    ) -> std::sync::mpsc::Sender<()> {
        let (finish, held) = std::sync::mpsc::channel();
        *self.held_close.lock().unwrap() = Some(held);
        *self.reopen_waits.lock().unwrap() = Some(reopen_waits);
        finish
    }

    fn endpoint_for(&self, home: &Path, session: &str) -> PathBuf {
        #[cfg(test)]
        if let Some(shared) = self.shared.lock().unwrap().clone() {
            return shared;
        }
        paneflow_home::pane_endpoint_path(home, session)
    }

    fn release(&self, ended: impl Fn(&str, &OpenEndpoint) -> bool) -> Vec<String> {
        let retired: Vec<(String, PaneListener, Closing<'_>)> = {
            let mut state = self.lock();
            let Endpoints { open, closing } = &mut *state;
            open.extract_if(|session, held| ended(session, held))
                .map(|(session, OpenEndpoint { listener, .. })| {
                    let endpoint = listener.endpoint.clone();
                    closing.insert(endpoint.clone());
                    let mark = Closing {
                        owner: self,
                        endpoint,
                    };
                    (session, listener, mark)
                })
                .collect()
        };
        retired
            .into_iter()
            .map(|(session, listener, mark)| {
                #[cfg(test)]
                if let Some(held) = self.held_close.lock().unwrap().take() {
                    let _ = held.recv();
                }
                drop(listener);
                drop(mark);
                session
            })
            .collect()
    }

    pub fn is_open(&self, session: &str) -> bool {
        self.lock().open.contains_key(session)
    }

    pub fn sessions(&self) -> Vec<String> {
        self.lock().open.keys().cloned().collect()
    }

    pub fn ensure(
        &self,
        home: &Path,
        identity: PaneIdentity,
        launch: LaunchId,
        serve: &ServeConnection,
    ) -> io::Result<()> {
        let endpoint = self.endpoint_for(home, &identity.session);
        refuse_unusable(&endpoint, &identity.session)?;
        let current =
            |listener: &PaneListener| listener.identity == identity && listener.endpoint_present();
        let deadline = Instant::now() + PREVIOUS_CLOSE_DEADLINE;
        let mut state = self.lock();
        loop {
            let reusable = state.open.get_mut(&identity.session).map(|held| {
                let reusable = current(&held.listener);
                if reusable {
                    held.launch = launch;
                }
                reusable
            });
            match reusable {
                Some(true) => return Ok(()),
                Some(false) => {
                    drop(state);
                    self.release(|session, held| {
                        session == identity.session && !current(&held.listener)
                    });
                    state = self.lock();
                }
                None if state.closing.contains(&endpoint) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("{} is still closing", endpoint.display()),
                        ));
                    }
                    #[cfg(test)]
                    if let Some(waits) = self.reopen_waits.lock().unwrap().take() {
                        let _ = waits.send(());
                    }
                    state = self
                        .closed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                None => break,
            }
        }
        if state
            .open
            .values()
            .any(|held| held.listener.endpoint == endpoint)
        {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("{} already serves another pane", endpoint.display()),
            ));
        }
        if let Some(unowned) = pane_dir_of(&endpoint) {
            remove_dir(unowned);
        }
        let session = identity.session.clone();
        let listener = PaneListener::open_at(endpoint, identity, Arc::clone(serve))?;
        state
            .open
            .insert(session, OpenEndpoint { listener, launch });
        Ok(())
    }

    pub fn holder(&self, session: &str) -> Option<LaunchId> {
        self.lock().open.get(session).map(|held| held.launch)
    }

    pub fn close_held_by(&self, session: &str, launch: LaunchId) -> bool {
        !self
            .release(|open, held| open == session && held.launch == launch)
            .is_empty()
    }

    pub fn close(&self, session: &str) -> bool {
        !self.release(|open, _| open == session).is_empty()
    }

    pub fn retain(&self, live: impl Fn(&str) -> bool) -> Vec<String> {
        self.release(|session, _| !live(session))
    }

    pub fn close_all(&self) {
        self.release(|_, _| true);
    }
}

pub fn remove_stale_pane_dirs(home: &Path) {
    let Ok(entries) = std::fs::read_dir(paneflow_home::panes_dir_in(home)) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .file_name()
                .to_str()
                .is_some_and(paneflow_home::is_pane_session_name)
        {
            remove_dir(&entry.path());
        }
    }
}

fn remove_dir(dir: &Path) {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(
            "paneflow: cannot remove the pane endpoint directory {}: {error}",
            dir.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_LAUNCH: LaunchId = 1;

    fn serve_whoami() -> ServeConnection {
        Arc::new(|mut connection: Duplex, principal: Principal| {
            let line = format!("{}\n", principal.kind());
            let _ = connection
                .send_half()
                .send_all(line.as_bytes(), std::time::Duration::from_secs(30));
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_pane_endpoint_serves_its_pane_and_is_removed_when_closed() {
        use std::io::BufRead as _;
        let home = tempfile::tempdir().unwrap();
        let endpoints = PaneEndpoints::default();
        let identity = PaneIdentity {
            session: "a-session".into(),
            workspace: Some("w".into()),
        };
        endpoints
            .ensure(home.path(), identity, FIRST_LAUNCH, &serve_whoami())
            .unwrap();
        let path = paneflow_home::pane_endpoint_path(home.path(), "a-session");
        let stream = std::os::unix::net::UnixStream::connect(&path).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream)
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "pane");
        assert!(endpoints.close("a-session"));
        assert!(!path.exists());
        assert!(!path.parent().unwrap().exists());
        assert!(!endpoints.is_open("a-session"));
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_no_pane_holds_is_replaced_and_never_trusted() {
        let home = tempfile::tempdir().unwrap();
        let dir = paneflow_home::pane_dir_in(home.path(), "a-session");
        std::fs::create_dir_all(dir.join("left")).unwrap();
        let endpoints = PaneEndpoints::default();
        endpoints
            .ensure(
                home.path(),
                PaneIdentity {
                    session: "a-session".into(),
                    workspace: None,
                },
                FIRST_LAUNCH,
                &serve_whoami(),
            )
            .unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["host.sock"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_deleted_is_refused_naming_the_path_and_the_remedy() {
        use std::os::unix::fs::PermissionsExt as _;
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipped: root deletes a directory whatever its mode");
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let dir = paneflow_home::pane_dir_in(home.path(), "a-session");
        let locked = dir.join("locked");
        std::fs::create_dir_all(locked.join("kept")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let endpoints = PaneEndpoints::default();
        let open = || {
            let identity = PaneIdentity {
                session: "a-session".into(),
                workspace: None,
            };
            endpoints.ensure(home.path(), identity, FIRST_LAUNCH, &serve_whoami())
        };
        let refused = open();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        let message = refused.unwrap_err().to_string();
        assert!(message.contains(&dir.display().to_string()), "{message}");
        assert!(message.contains("delete it"), "{message}");
        assert!(locked.join("kept").exists());
        open().unwrap();
        assert!(!locked.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_pane_endpoint_serves_in_a_home_as_deep_as_the_macos_temporary_directory() {
        use std::io::BufRead as _;
        use std::os::unix::fs::PermissionsExt as _;
        const MACOS_TEMPORARY_HOME: &str =
            "/var/folders/q5/xlpmsm3s0x30clpb_kxky0lr0000gn/T/.tmpqF8gmf";
        const MACOS_SUN_PATH_BYTES: usize = 104;
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let depth = MACOS_TEMPORARY_HOME.len() - root.path().as_os_str().len() - 1;
        let home = root.path().join("h".repeat(depth));
        assert_eq!(home.as_os_str().len(), MACOS_TEMPORARY_HOME.len());
        let session = crate::SessionId::new().to_string();
        let endpoints = PaneEndpoints::default();
        endpoints
            .ensure(
                &home,
                PaneIdentity {
                    session: session.clone(),
                    workspace: None,
                },
                FIRST_LAUNCH,
                &serve_whoami(),
            )
            .unwrap();
        let path = paneflow_home::pane_endpoint_path(&home, &session);
        assert!(
            path.as_os_str().len() < MACOS_SUN_PATH_BYTES,
            "{}",
            path.display()
        );
        let mut line = String::new();
        std::io::BufReader::new(std::os::unix::net::UnixStream::connect(&path).unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "pane");
        for (guarded, mode) in [(path.as_path(), 0o600), (path.parent().unwrap(), 0o700)] {
            let actual = std::fs::metadata(guarded).unwrap().permissions().mode() & 0o777;
            assert_eq!(actual, mode, "{}: {actual:o}", guarded.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_home_too_deep_for_any_socket_is_refused_naming_the_path_and_the_remedy() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let home = root.path().join("h".repeat(100));
        let refused = PaneEndpoints::default()
            .ensure(
                &home,
                PaneIdentity {
                    session: "a-session".into(),
                    workspace: None,
                },
                FIRST_LAUNCH,
                &serve_whoami(),
            )
            .unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        let message = refused.to_string();
        let endpoint = paneflow_home::pane_endpoint_path(&home, "a-session");
        assert!(
            message.contains(&endpoint.display().to_string()),
            "{message}"
        );
        assert!(message.contains("PANEFLOW_HOME"), "{message}");
        assert!(!home.exists());
    }

    fn greeting(endpoint: &Path) -> String {
        use std::io::BufRead as _;
        #[cfg(unix)]
        let stream = std::os::unix::net::UnixStream::connect(endpoint).unwrap();
        #[cfg(windows)]
        let stream = std::fs::File::open(endpoint).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream)
            .read_line(&mut line)
            .unwrap();
        line.trim().to_string()
    }

    #[test]
    fn a_pane_stuck_closing_blocks_no_other_pane_and_reopens_after_it_ends() {
        const PATIENCE: Duration = Duration::from_secs(60);
        let home = Arc::new(tempfile::tempdir().unwrap());
        let endpoints = Arc::new(PaneEndpoints::default());
        let open = |session: &str| {
            let (home, endpoints) = (Arc::clone(&home), Arc::clone(&endpoints));
            let identity = PaneIdentity {
                session: session.into(),
                workspace: None,
            };
            let (done, outcome) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let opened = endpoints.ensure(home.path(), identity, FIRST_LAUNCH, &serve_whoami());
                let _ = done.send(opened);
            });
            outcome
        };
        open("stuck").recv_timeout(PATIENCE).unwrap().unwrap();
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        {
            let mut state = endpoints.lock();
            let listener = &mut state.open.get_mut("stuck").unwrap().listener;
            let accepting = listener.thread.take().unwrap();
            listener.thread = Some(std::thread::spawn(move || {
                let _ = finished.recv();
                let _ = accepting.join();
            }));
        }
        let closing = {
            let endpoints = Arc::clone(&endpoints);
            std::thread::spawn(move || endpoints.close("stuck"))
        };
        let started = Instant::now();
        while endpoints.is_open("stuck") {
            assert!(started.elapsed() < PATIENCE);
            std::thread::yield_now();
        }

        open("other").recv_timeout(PATIENCE).unwrap().unwrap();
        let other = paneflow_home::pane_endpoint_path(home.path(), "other");
        assert_eq!(greeting(&other), "pane");

        let reopened = [open("stuck"), open("stuck")];
        finish.send(()).unwrap();
        assert!(closing.join().unwrap());
        for opened in reopened {
            opened.recv_timeout(PATIENCE).unwrap().unwrap();
        }
        let stuck = paneflow_home::pane_endpoint_path(home.path(), "stuck");
        assert_eq!(greeting(&stuck), "pane");
    }

    #[test]
    fn an_empty_directory_made_just_before_a_pane_opens_never_stops_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = paneflow_home::pane_dir_in(home.path(), "a-session");
        std::fs::create_dir_all(&dir).unwrap();
        let holder = PaneDir::create(&dir).unwrap();
        assert!(dir.is_dir());
        drop(holder);
        assert!(!dir.exists());
    }

    #[test]
    fn a_pane_directory_has_one_holder_and_goes_only_with_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = paneflow_home::pane_dir_in(home.path(), "a-session");
        let holder = PaneDir::create(&dir).unwrap();
        let kept = dir.join("kept");
        std::fs::write(&kept, b"").unwrap();
        let second = PaneDir::create(&dir).err().unwrap();
        assert_eq!(second.kind(), io::ErrorKind::AlreadyExists);
        let message = second.to_string();
        assert!(message.contains(&dir.display().to_string()), "{message}");
        assert!(message.contains("delete it"), "{message}");
        assert!(kept.exists());
        drop(holder);
        assert!(!dir.exists());
    }

    #[test]
    fn a_new_server_removes_every_pane_directory_a_previous_one_left() {
        let home = tempfile::tempdir().unwrap();
        let panes = paneflow_home::panes_dir_in(home.path());
        let left_by_session_name = panes.join("0b5f3c1e-7d1a-4f0e-9a4b-2c8d6e1f3a5b");
        let left = paneflow_home::pane_dir_in(home.path(), "a-session");
        let unrelated = panes.join("not a pane");
        for dir in [&left_by_session_name, &left, &unrelated] {
            std::fs::create_dir_all(dir).unwrap();
        }
        remove_stale_pane_dirs(home.path());
        assert!(!left_by_session_name.exists());
        assert!(!left.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn a_session_name_that_is_not_one_token_opens_no_endpoint() {
        let home = tempfile::tempdir().unwrap();
        let refused = PaneEndpoints::default().ensure(
            home.path(),
            PaneIdentity {
                session: "../escape".into(),
                workspace: None,
            },
            FIRST_LAUNCH,
            &serve_whoami(),
        );
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(windows)]
    mod closing_a_pane_endpoint_returns {
        use super::*;
        use crate::server::pipe_accept::accept_order::assert_returns;
        use interprocess::local_socket::{GenericFilePath, prelude::*};

        fn connect(endpoint: &Path) -> Stream {
            Stream::connect(endpoint.to_fs_name::<GenericFilePath>().unwrap()).unwrap()
        }

        fn identity() -> PaneIdentity {
            PaneIdentity {
                session: "a-session".into(),
                workspace: None,
            }
        }

        fn hold_the_accept_of_a_client_that_left(pane: &PaneListener, endpoint: &Path) {
            let accept = pane
                .shutdown
                .pipe_accept
                .order
                .hold_next_accept_until_a_cancel();
            let accepted = connect(endpoint);
            accept.wait_until_held();
            drop(accepted);
            let second_unless_the_first_still_occupies_the_pipe =
                Duplex::connect(endpoint, std::time::Duration::ZERO);
            drop(second_unless_the_first_still_occupies_the_pipe);
        }

        #[test]
        fn when_closed_before_the_accept_loop_waits() {
            let home = tempfile::tempdir().unwrap();
            let endpoint = paneflow_home::pane_endpoint_path(home.path(), "a-session");
            let pane = PaneListener::open(home.path(), identity(), serve_whoami()).unwrap();
            hold_the_accept_of_a_client_that_left(&pane, &endpoint);
            assert_returns("closing the pane endpoint", move || drop(pane));
            PaneListener::open(home.path(), identity(), serve_whoami())
                .expect("a closed pane endpoint can be opened again");
        }

        #[test]
        fn and_frees_its_name_while_a_request_is_still_being_answered() {
            let home = tempfile::tempdir().unwrap();
            let endpoint = paneflow_home::pane_endpoint_path(home.path(), "a-session");
            let (served, serving) = std::sync::mpsc::channel();
            let (answer, answered) = std::sync::mpsc::channel::<()>();
            let answered = Mutex::new(answered);
            let serve: ServeConnection = Arc::new(move |connection, _| {
                let _ = served.send(());
                let _ = answered.lock().unwrap().recv();
                drop(connection);
            });
            let pane = PaneListener::open(home.path(), identity(), serve).unwrap();
            let client = connect(&endpoint);
            serving
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the client is served");
            drop(pane);
            PaneListener::open(home.path(), identity(), serve_whoami())
                .expect("a closed pane endpoint can be opened again");
            drop(answer);
            drop(client);
        }

        #[test]
        fn when_the_accept_loop_just_refused_a_client_over_its_limit() {
            let home = tempfile::tempdir().unwrap();
            let endpoint = paneflow_home::pane_endpoint_path(home.path(), "a-session");
            let (served, serving) = std::sync::mpsc::channel();
            let serve: ServeConnection = Arc::new(move |mut connection: Duplex, _| {
                let _ = served.send(());
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
                let _ = connection.recv_half().recv(&mut [0], deadline);
            });
            let pane = PaneListener::open(home.path(), identity(), serve).unwrap();
            let clients: Vec<Stream> = (0..CONNECTIONS_PER_PANE_ENDPOINT)
                .map(|_| {
                    let client = connect(&endpoint);
                    serving
                        .recv_timeout(std::time::Duration::from_secs(30))
                        .expect("a client under the limit is served");
                    client
                })
                .collect();
            hold_the_accept_of_a_client_that_left(&pane, &endpoint);
            assert_returns("closing the pane endpoint", move || drop(pane));
            drop(clients);
        }

        fn listen_on_another_instance(endpoint: &Path) -> std::os::windows::io::OwnedHandle {
            use std::os::windows::io::FromRawHandle as _;
            use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
            use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
            use windows_sys::Win32::System::Pipes::{
                CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
            };
            let name = widestring::U16CString::from_os_str(endpoint).unwrap();
            let instance = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE,
                    PIPE_UNLIMITED_INSTANCES,
                    512,
                    512,
                    0,
                    std::ptr::null(),
                )
            };
            assert_ne!(
                instance,
                INVALID_HANDLE_VALUE,
                "{}",
                io::Error::last_os_error()
            );
            unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(instance) }
        }

        #[test]
        fn when_another_process_listens_on_the_same_pipe() {
            let home = tempfile::tempdir().unwrap();
            let endpoint = paneflow_home::pane_endpoint_path(home.path(), "a-session");
            let (served, serving) = std::sync::mpsc::channel();
            let serve: ServeConnection = Arc::new(move |connection, _| {
                let _ = served.send(connection);
            });
            let pane = PaneListener::open(home.path(), identity(), serve).unwrap();
            let foreign: Vec<_> = (0..4)
                .map(|_| listen_on_another_instance(&endpoint))
                .collect();
            let client = connect(&endpoint);
            let accepted = serving
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the pane endpoint makes a younger instance once it served a client");
            assert_returns("closing the pane endpoint", move || drop(pane));
            drop((foreign, client, accepted));
        }
    }
}
