use super::*;

pub(super) fn fixture_agent_accounts(home: &Path) -> [(&'static str, PathBuf); 2] {
    let accounts = home.join("agent-accounts");
    paneflow_host::agent::ACCOUNT_ENV_KEYS.map(|key| (key, accounts.join(key.to_lowercase())))
}

const WORKER_START_DEADLINE: Duration = Duration::from_secs(15);

pub(super) struct WorkerProcess {
    pub(super) child: Option<std::process::Child>,
    pub(super) pid: u32,
    pub(super) endpoint: PathBuf,
}

impl WorkerProcess {
    pub(super) fn start(home: &Path, host_pid: u32) -> Option<Self> {
        let endpoint = paneflow_home::host_endpoint_path(home);
        match paneflow_serve::bootstrap::probe(home, &endpoint) {
            paneflow_serve::bootstrap::Probe::Running(identity)
                if identity.in_server && identity.pid == host_pid =>
            {
                let give_up = Instant::now() + WORKER_START_DEADLINE;
                while !answers_worker_status(&endpoint) {
                    assert!(
                        Instant::now() < give_up,
                        "the server (pid {host_pid}) never answered worker.status on {} within {WORKER_START_DEADLINE:?}",
                        endpoint.display()
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
                Some(Self {
                    child: None,
                    pid: host_pid,
                    endpoint,
                })
            }
            other => panic!(
                "worker.hello on {} did not identify server {host_pid}: {other:?}",
                endpoint.display()
            ),
        }
    }

    pub(super) fn runs_in_server(&self) -> bool {
        self.child.is_none()
    }

    pub(super) fn spawn_answering(home: &Path, mut command: Command, deadline: Duration) -> Self {
        let log_path = home.join("worker-benchmark.log");
        let log = std::fs::File::create(&log_path).unwrap();
        command
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().expect("benchmark worker starts");
        let endpoint = paneflow_home::host_endpoint_path(home);
        let pid = child.id();
        let give_up = Instant::now() + deadline;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "the benchmark worker exited with {status} before the measurement; worker log tail:\n{}",
                    log_tail(&log_path)
                );
            }
            let answering = match paneflow_serve::bootstrap::probe_within(
                home,
                &endpoint,
                Instant::now() + Duration::from_millis(500),
            ) {
                paneflow_serve::bootstrap::Probe::Running(identity) => Some(identity.pid),
                _ => None,
            };
            match answering {
                Some(answering) if answering == pid && answers_worker_status(&endpoint) => {
                    return Self {
                        child: Some(child),
                        pid,
                        endpoint,
                    };
                }
                Some(answering) if answering != pid => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "the worker endpoint {} is answered by pid {answering}, not by the benchmark worker (pid {pid}); worker log tail:\n{}",
                        endpoint.display(),
                        log_tail(&log_path)
                    );
                }
                _ if Instant::now() >= give_up => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "the benchmark worker (pid {pid}) never answered worker.status on {} within {deadline:?}; worker log tail:\n{}",
                        endpoint.display(),
                        log_tail(&log_path)
                    );
                }
                _ => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

fn answers_worker_status(endpoint: &Path) -> bool {
    HostClient::connect_within(
        endpoint,
        &ClientHello::control("persistent-bench"),
        Duration::from_millis(500),
    )
    .is_ok_and(|mut control| {
        control
            .call_within("worker.status", json!({}), Duration::from_millis(500))
            .is_ok()
    })
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

pub(super) struct Follower {
    pub(super) stop: Arc<AtomicBool>,
    finished: std::sync::mpsc::Receiver<Result<(), String>>,
    pub(super) attach_ms: f64,
    pub(super) checkpoint_bytes: usize,
}

const DESKTOP_READY_DEADLINE: Duration = Duration::from_secs(30);
const SERVER_STOP_DEADLINE: Duration = Duration::from_secs(10);

pub(super) struct StartedServer {
    home: PathBuf,
    host: paneflow_host::ProcessIdentity,
    ledger: Arc<FixtureLedger>,
}

impl StartedServer {
    pub(super) fn adopt(home: &Path, adoption: &bootstrap::HostAdoption) -> Self {
        Self {
            home: home.to_path_buf(),
            host: paneflow_host::ProcessIdentity::capture(adoption.identity.pid),
            ledger: FixtureLedger::new(),
        }
    }

    pub(super) fn ledger(&self) -> Arc<FixtureLedger> {
        Arc::clone(&self.ledger)
    }

    fn shut_down(&self) {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        if let Ok(mut client) =
            HostClient::connect(&endpoint, &ClientHello::local("harness-cleanup"))
        {
            let _ = client.call("host.shutdown", json!({"force": true}));
        }
        let deadline = Instant::now() + SERVER_STOP_DEADLINE;
        while self.host.is_provably_live() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for StartedServer {
    fn drop(&mut self) {
        if self.host.is_provably_live() {
            self.shut_down();
        }
        let fixtures: Vec<_> = self
            .ledger
            .owned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(_, process)| *process)
            .collect();
        for process in fixtures.into_iter().chain([self.host]) {
            if process.is_provably_live() {
                let _ = super::kill_signal_delivered(process.pid);
            }
        }
    }
}

const QUIET_DESKTOP_CONFIG: &[u8] =
    br#"{"telemetry":{"enabled":false},"terminal":{"cursor_blink":"off"}}"#;

const BLINKING_DESKTOP_CONFIG: &[u8] =
    br#"{"telemetry":{"enabled":false},"terminal":{"cursor_blink":"on"}}"#;
const SPREAD_SPACES: [(&str, &str); 2] = [
    ("5f6a1c2e-0b3d-4e8f-9a7b-1c2d3e4f5a01", "Work"),
    ("5f6a1c2e-0b3d-4e8f-9a7b-1c2d3e4f5a02", "Perso"),
];

fn spread_space(index: usize) -> Option<&'static str> {
    index
        .checked_rem(SPREAD_SPACES.len() + 1)
        .and_then(|slot| slot.checked_sub(1))
        .map(|slot| SPREAD_SPACES[slot].0)
}

fn blinking_config_with_spaces() -> Vec<u8> {
    let mut config: Value = serde_json::from_slice(BLINKING_DESKTOP_CONFIG).unwrap();
    config["spaces"] = SPREAD_SPACES
        .iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect();
    serde_json::to_vec(&config).unwrap()
}

pub(super) const WINDOW_COUNTERS_ACTION: &str = "counters";
const WINDOW_READ_ACTION: &str = "surface_read";
const CLIENT_LIST_DEADLINE: Duration = Duration::from_secs(5);
const PERFORM_DEADLINE: Duration = Duration::from_secs(15);

pub(super) fn window_client(server: &Path, pid: u32) -> Result<String, String> {
    let listed = paneflow_ipc_client::call_lane::call_once(
        server,
        "client.list",
        &json!({"performs": WINDOW_COUNTERS_ACTION}),
        CLIENT_LIST_DEADLINE,
    )
    .map_err(|error| format!("client.list failed: {error}"))?;
    listed["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|client| client["pid"] == pid)
        .and_then(|client| client["client_id"].as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            format!("no client of pid {pid} performs {WINDOW_COUNTERS_ACTION}: {listed}")
        })
}

pub(super) fn perform_on_window(
    server: &Path,
    window: &str,
    action: &str,
    args: Value,
) -> Result<Value, String> {
    paneflow_ipc_client::call_lane::call_once(
        server,
        "client.perform",
        &json!({"client_id": window, "action": action, "args": args}),
        PERFORM_DEADLINE,
    )
    .map_err(|error| error.to_string())
}

pub(super) struct DesktopProcess {
    pub(super) child: std::process::Child,
    pub(super) server: PathBuf,
    pub(super) window: Option<String>,
    pub(super) restored_ms: f64,
    pub(super) surfaces: Value,
}

impl DesktopProcess {
    pub(super) fn perform_on_window(&self, action: &str, args: Value) -> Result<Value, String> {
        let window = match &self.window {
            Some(window) => window.clone(),
            None => window_client(&self.server, self.child.id())?,
        };
        perform_on_window(&self.server, &window, action, args)
    }

    pub(super) fn start(home: &Path, sessions: &[SessionId]) -> Option<Self> {
        std::env::var_os("PANEFLOW_BENCH_DESKTOP")?;
        Some(Self::start_enabled(home, sessions))
    }

    pub(super) fn start_enabled(home: &Path, sessions: &[SessionId]) -> Self {
        Self::start_ready(home, sessions, Some("fixture idle"), DESKTOP_READY_DEADLINE)
    }

    pub(super) fn start_listing(home: &Path, sessions: &[SessionId]) -> Self {
        Self::start_ready(home, sessions, None, DESKTOP_READY_DEADLINE)
    }

    pub(super) fn start_ready(
        home: &Path,
        sessions: &[SessionId],
        ready_marker: Option<&str>,
        ready_deadline: Duration,
    ) -> Self {
        Self::start_ready_in(home, home, sessions, ready_marker, ready_deadline)
    }

    pub(super) fn start_ready_in(
        home: &Path,
        cwd: &Path,
        sessions: &[SessionId],
        ready_marker: Option<&str>,
        ready_deadline: Duration,
    ) -> Self {
        Self::launch(
            home,
            &Self::one_tab_per_session(cwd, sessions),
            QUIET_DESKTOP_CONFIG,
            sessions.len(),
            ready_marker,
            ready_deadline,
        )
    }

    pub(super) fn start_blinking(
        home: &Path,
        sessions: &[SessionId],
        ready_marker: Option<&str>,
        ready_deadline: Duration,
    ) -> Self {
        Self::launch(
            home,
            &Self::one_tab_per_session(home, sessions),
            BLINKING_DESKTOP_CONFIG,
            sessions.len(),
            ready_marker,
            ready_deadline,
        )
    }

    fn one_tab_per_session(cwd: &Path, sessions: &[SessionId]) -> Value {
        let workspaces: Vec<_> = sessions
            .chunks(32)
            .enumerate()
            .map(|(index, sessions)| {
                json!({
                    "title": format!("Persistent baseline {index}"),
                    "cwd": cwd.display().to_string(),
                    "tabs": sessions.iter().map(|session| json!({
                        "title": session.as_str(),
                        "layout": {"type": "pane", "surfaces": [{"surface_type": "terminal", "session": session, "custom_name": session.as_str()}]},
                    })).collect::<Vec<_>>(),
                    "active_tab": 0,
                })
            })
            .collect();
        json!({"version": 3, "active_workspace": 0, "workspaces": workspaces})
    }

    pub(super) fn start_one_workspace_per_session(
        home: &Path,
        workspaces: &[(PathBuf, SessionId)],
        ready_deadline: Duration,
    ) -> Self {
        let saved = json!({
            "version": 3,
            "active_workspace": 0,
            "workspaces": workspaces.iter().enumerate().map(|(index, (cwd, session))| {
                let mut workspace = json!({
                    "title": format!("Workspace {index:02}"),
                    "cwd": cwd.display().to_string(),
                    "tabs": [{
                        "title": session.as_str(),
                        "layout": {"type": "pane", "surfaces": [{"surface_type": "terminal", "session": session, "custom_name": session.as_str()}]},
                    }],
                    "active_tab": 0,
                });
                if let Some(space) = spread_space(index) {
                    workspace["space"] = json!(space);
                }
                workspace
            }).collect::<Vec<_>>(),
        });
        Self::launch(
            home,
            &saved,
            &blinking_config_with_spaces(),
            workspaces.len(),
            None,
            ready_deadline,
        )
    }

    pub(super) fn start_in_two_panes(
        home: &Path,
        sessions: &[SessionId],
        ready_deadline: Duration,
    ) -> Self {
        let pane = |sessions: &[SessionId]| {
            json!({
                "type": "pane",
                "surfaces": sessions
                    .iter()
                    .map(|session| json!({"surface_type": "terminal", "session": session, "custom_name": session.as_str()}))
                    .collect::<Vec<_>>(),
            })
        };
        let (left, right) = sessions.split_at(sessions.len() / 2);
        let saved = json!({
            "version": 3,
            "active_workspace": 0,
            "workspaces": [{
                "title": "Tab badges",
                "cwd": home.display().to_string(),
                "tabs": [{
                    "title": "badges",
                    "layout": {"type": "split", "direction": "horizontal", "children": [pane(left), pane(right)]},
                }],
                "active_tab": 0,
            }],
        });
        Self::launch(
            home,
            &saved,
            QUIET_DESKTOP_CONFIG,
            sessions.len(),
            None,
            ready_deadline,
        )
    }

    fn launch(
        home: &Path,
        saved: &Value,
        config: &[u8],
        expected_surfaces: usize,
        ready_marker: Option<&str>,
        ready_deadline: Duration,
    ) -> Self {
        let executable = std::env::var_os("PANEFLOW_BENCH_CONTROLLER")
            .expect("desktop benchmark requires PANEFLOW_BENCH_CONTROLLER");
        let _: paneflow_config::schema::SessionState =
            serde_json::from_value(saved.clone()).unwrap();
        std::fs::write(
            home.join("session.json"),
            serde_json::to_vec(saved).unwrap(),
        )
        .unwrap();
        std::fs::write(home.join("paneflow.json"), config).unwrap();
        let log_path = home.join(format!("desktop-{expected_surfaces}.log"));
        let log = std::fs::File::create(&log_path).unwrap();
        let started = Instant::now();
        let child = Command::new(executable)
            .env("PANEFLOW_HOME", home)
            .envs(fixture_agent_accounts(home))
            .env(
                "PANEFLOW_UPDATE_FEED_URL",
                "http://127.0.0.1:9/fixture.json",
            )
            .env("RUST_LOG", "info")
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .expect("native desktop starts");
        let mut desktop = Self {
            child,
            server: paneflow_home::host_endpoint_path(home),
            window: None,
            restored_ms: 0.0,
            surfaces: Value::Null,
        };
        let deadline = Instant::now() + ready_deadline;
        let mut progress = Restoration::default();
        loop {
            assert!(
                desktop.child.try_wait().unwrap().is_none(),
                "desktop exited\n{}",
                log_tail(&log_path)
            );
            assert!(
                Instant::now() < deadline,
                "desktop restoration watchdog: {} of {} surfaces laid out, the first {} showing {ready_marker:?}; last attempt: {}\n{}\n{}",
                progress.laid_out,
                expected_surfaces,
                progress.ready_prefix,
                progress.last_attempt,
                log_tail(&log_path),
                stall_samples(desktop.child.id(), home)
            );
            match progress.advance(&desktop, expected_surfaces, ready_marker) {
                Ok((window, surfaces)) => {
                    desktop.restored_ms = started.elapsed().as_secs_f64() * 1000.0;
                    desktop.window = Some(window);
                    desktop.surfaces = json!({"surfaces": surfaces});
                    return desktop;
                }
                Err(reason) => progress.last_attempt = reason,
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

struct Restoration {
    laid_out: usize,
    ready_prefix: usize,
    last_attempt: String,
}

impl Default for Restoration {
    fn default() -> Self {
        Self {
            laid_out: 0,
            ready_prefix: 0,
            last_attempt: "no attempt yet".to_string(),
        }
    }
}

impl Restoration {
    fn advance(
        &mut self,
        desktop: &DesktopProcess,
        expected_surfaces: usize,
        ready_marker: Option<&str>,
    ) -> Result<(String, Vec<Value>), String> {
        let window = window_client(&desktop.server, desktop.child.id())?;
        let surfaces = laid_out_terminals(&desktop.server)?;
        self.laid_out = surfaces.len();
        if self.laid_out != expected_surfaces {
            return Err(format!(
                "the server lays out {} terminal surfaces",
                self.laid_out
            ));
        }
        let mut window_read = Ok(());
        self.ready_prefix = surfaces
            .iter()
            .take_while(|surface| {
                let read = perform_on_window(
                    &desktop.server,
                    &window,
                    WINDOW_READ_ACTION,
                    json!({"surface_id": surface["surface_id"], "lines": 24}),
                );
                match read {
                    Ok(screen) => {
                        ready_marker.is_none_or(|marker| screen.to_string().contains(marker))
                    }
                    Err(reason) => {
                        window_read = Err(reason);
                        false
                    }
                }
            })
            .count();
        window_read?;
        if self.ready_prefix != self.laid_out {
            return Err(format!(
                "the window shows {ready_marker:?} on {} of {} surfaces",
                self.ready_prefix, self.laid_out
            ));
        }
        Ok((window, surfaces))
    }
}

fn server_call(server: &Path, method: &str, params: Value) -> Result<Value, String> {
    paneflow_ipc_client::call_lane::call_once(server, method, &params, CLIENT_LIST_DEADLINE)
        .map_err(|error| format!("{method} failed: {error}"))
}

pub(super) fn server_screen(server: &Path, session: &Value, lines: u64) -> Result<Value, String> {
    server_call(
        server,
        "surface.read",
        json!({"session": session, "lines": lines}),
    )
}

pub(super) fn laid_out_terminals(server: &Path) -> Result<Vec<Value>, String> {
    let listed = server_call(server, "workspace.list", json!({}))?;
    let mut workspaces: Vec<&Value> = listed["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    workspaces.sort_by_key(|workspace| workspace["index"].as_u64());
    let mut terminals = Vec::new();
    for workspace in workspaces {
        let view = server_call(
            server,
            "workspace.view",
            json!({"workspace_id": workspace["workspace_id"]}),
        )?;
        for tab in view["tabs"].as_array().into_iter().flatten() {
            for pane in tab["panes"].as_array().into_iter().flatten() {
                for surface in pane["surfaces"].as_array().into_iter().flatten() {
                    if surface["kind"] == "terminal" {
                        terminals.push(json!({
                            "surface_id": surface["surface_id"],
                            "session": surface["session"],
                            "workspace_id": workspace["workspace_id"],
                        }));
                    }
                }
            }
        }
    }
    Ok(terminals)
}

#[cfg(target_os = "macos")]
fn stall_samples(desktop_pid: u32, home: &Path) -> String {
    let dir = std::env::var_os("PANEFLOW_BENCH_OUT")
        .map(PathBuf::from)
        .and_then(|out| out.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| home.to_path_buf());
    let related = Command::new("pgrep")
        .arg("-f")
        .arg(home)
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let pids: Vec<u32> = std::iter::once(desktop_pid)
        .chain(
            related
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok()),
        )
        .collect();
    let running: Vec<_> = pids
        .iter()
        .filter_map(|pid| {
            let path = dir.join(format!("watchdog-sample-{pid}.txt"));
            Command::new("sample")
                .arg(pid.to_string())
                .arg("3")
                .arg("-file")
                .arg(&path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()
                .map(|child| (child, path))
        })
        .collect();
    let mut report = Vec::new();
    for (mut child, path) in running {
        let _ = child.wait();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        report.push(format!("== {}", path.display()));
        report.extend(
            text.lines()
                .filter(|line| line.starts_with("Process:"))
                .map(str::to_owned),
        );
        report.extend(
            text.lines()
                .skip_while(|line| !line.starts_with("Sort by top of stack"))
                .take(16)
                .map(str::to_owned),
        );
    }
    report.join("\n")
}

#[cfg(not(target_os = "macos"))]
fn stall_samples(_desktop_pid: u32, _home: &Path) -> String {
    String::new()
}

fn log_tail(path: &Path) -> String {
    let text = std::fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let lines: Vec<_> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

impl Drop for DesktopProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn warm_desktop_panes(
    desktop: &DesktopProcess,
    client: &mut HostClient,
    sessions: &[SessionId],
) -> Value {
    let surfaces = desktop.surfaces["surfaces"].as_array().unwrap();
    assert_eq!(surfaces.len(), sessions.len());
    let started = Instant::now();
    for session in sessions {
        let surface = surfaces
            .iter()
            .find(|surface| surface["session"] == session.as_str())
            .unwrap_or_else(|| panic!("the server lays out no surface for {session}"));
        let focused = server_call(
            &desktop.server,
            "surface.focus",
            json!({"surface_id": surface["surface_id"]}),
        )
        .unwrap();
        assert_eq!(focused["focused"], true);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let observed = client.inspect(session).unwrap().manifest.launch;
            if observed.cols == 80 && observed.rows == 24 {
                break;
            }
            if Instant::now() >= deadline {
                return json!({"pending": "a restored pane did not adopt the calibrated 80x24 window", "session": session, "cols": observed.cols, "rows": observed.rows});
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    if let Some(first) = surfaces.first() {
        let focused = server_call(
            &desktop.server,
            "surface.focus",
            json!({"surface_id": first["surface_id"]}),
        )
        .unwrap();
        assert_eq!(focused["focused"], true);
    }
    json!({"all_80x24": true, "panes": sessions.len(), "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0, "preparation": "each pane focused once through the server's surface.focus; first pane restored visible before sampling"})
}

#[cfg(windows)]
pub(super) fn fit_desktop_grid(
    desktop: &DesktopProcess,
    client: &mut HostClient,
    session: &SessionId,
) -> Value {
    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    struct Search {
        pid: u32,
        window: isize,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            callback: unsafe extern "system" fn(isize, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(window: isize, process: *mut u32) -> u32;
        fn IsWindowVisible(window: isize) -> i32;
        fn GetWindowRect(window: isize, rect: *mut Rect) -> i32;
        fn SetWindowPos(
            window: isize,
            after: isize,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
    }
    unsafe extern "system" fn find(window: isize, data: isize) -> i32 {
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(window, &mut pid);
        }
        if pid == search.pid && unsafe { IsWindowVisible(window) } != 0 {
            search.window = window;
            0
        } else {
            1
        }
    }
    let mut search = Search {
        pid: desktop.child.id(),
        window: 0,
    };
    unsafe {
        EnumWindows(find, (&raw mut search) as isize);
    }
    if search.window == 0 {
        return json!({"pending": "the owned native window was not found"});
    }
    let mut width_range = (800, 1800);
    let mut height_range = (500, 1200);
    let started = Instant::now();
    for attempt in 0..20 {
        let current = client.inspect(session).unwrap().manifest.launch;
        let mut rect = Rect::default();
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(search.window, &mut pid);
        }
        assert_eq!(
            pid,
            desktop.child.id(),
            "only the owned desktop can be resized"
        );
        assert_ne!(unsafe { GetWindowRect(search.window, &mut rect) }, 0);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if current.cols == 80 && current.rows == 24 {
            std::thread::sleep(Duration::from_millis(250));
            let stable = client.inspect(session).unwrap().manifest.launch;
            if stable.cols == 80 && stable.rows == 24 {
                return json!({"result": "80x24 observed", "attempts": attempt, "window_width": width, "window_height": height, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0});
            }
        }
        let next_dimension = |observed, target, current, range: &mut (i32, i32)| {
            if observed == target {
                return current;
            }
            if observed > target {
                range.1 = current - 1;
            } else {
                range.0 = current + 1;
            }
            (range.0 + (range.1 - range.0) / 2).clamp(1, 3000)
        };
        let next_width = next_dimension(current.cols, 80, width, &mut width_range);
        let next_height = next_dimension(current.rows, 24, height, &mut height_range);
        assert_ne!(
            unsafe { SetWindowPos(search.window, 0, 0, 0, next_width, next_height, 0x16) },
            0
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    json!({"pending": "80x24 window calibration did not converge within twenty bounded resize attempts"})
}

#[cfg(not(windows))]
pub(super) fn fit_desktop_grid(
    _desktop: &DesktopProcess,
    _client: &mut HostClient,
    _session: &SessionId,
) -> Value {
    json!({"pending": "automatic native window calibration is implemented only on Windows; observed dimensions are recorded"})
}

impl Follower {
    pub(super) fn attach(endpoint: &Path, session: &SessionId) -> Self {
        let mut client =
            HostClient::connect(endpoint, &ClientHello::local("persistent-follower")).unwrap();
        let started = Instant::now();
        let attachment = client.terminal(endpoint, session).unwrap();
        let attach_ms = started.elapsed().as_secs_f64() * 1000.0;
        let checkpoint_bytes = attachment.snapshot.len();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let (sender, finished) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name(format!("baseline-follower-{session}"))
            .spawn(move || {
                let result = attachment
                    .into_output()
                    .follow(|_| true, || !stopping.load(Ordering::Acquire))
                    .map_err(|error| error.to_string());
                let _ = sender.send(result);
            })
            .unwrap();
        Self {
            stop,
            finished,
            attach_ms,
            checkpoint_bytes,
        }
    }

    pub(super) fn finish(&self) {
        self.stop.store(true, Ordering::Release);
        self.finished
            .recv_timeout(Duration::from_secs(5))
            .expect("follower shutdown watchdog")
            .expect("follower completes");
    }
}

pub(super) fn paused_follower_probe(client: &mut HostClient, endpoint: &Path) -> Value {
    let session = client
        .create(&CreateSession {
            shell: Some(fixture_executable().display().to_string()),
            args: vec!["echo".to_string()],
            cols: Some(80),
            rows: Some(24),
            ..CreateSession::default()
        })
        .unwrap();
    let session_id = session.manifest.session;
    let mut follower =
        HostClient::connect(endpoint, &ClientHello::local("paused-follower")).unwrap();
    let generation = session.manifest.generation;
    let follower = follower
        .terminal(endpoint, &session_id)
        .unwrap()
        .into_output();
    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let mut first = true;
        let result = follower.follow(
            |_| {
                if first {
                    first = false;
                    paused_tx.send(()).unwrap();
                    resume_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                false
            },
            || true,
        );
        let _ = done_tx.send(result.map_err(|error| error.to_string()));
    });
    client
        .input(&session_id, generation, b"paused-follower-probe\r")
        .unwrap();
    paused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let pause_started = Instant::now();
    std::thread::sleep(Duration::from_millis(300));
    let control_started = Instant::now();
    assert!(client.inspect(&session_id).unwrap().live);
    let control_ms = control_started.elapsed().as_secs_f64() * 1000.0;
    let mut stream = HostClient::connect(endpoint, &ClientHello::local("paused-reattach")).unwrap();
    let attach_started = Instant::now();
    let reattached = stream.terminal(endpoint, &session_id).unwrap();
    let reattach_ms = attach_started.elapsed().as_secs_f64() * 1000.0;
    reattached
        .stream
        .close(paneflow_host::data_stream::CLOSE_STREAM_ENDED);
    resume_tx.send(()).unwrap();
    let paused_ms = pause_started.elapsed().as_secs_f64() * 1000.0;
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    client.stop(&session_id, Some(generation)).unwrap();
    json!({
        "result": "pass",
        "watchdog_s": 5,
        "paused_ms": paused_ms,
        "independent_inspect_ms": control_ms,
        "independent_reattach_ms": reattach_ms,
        "scope": "one follower pauses receipt; independent real IPC inspect and attachment complete; no queue-capacity claim",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_agent_config::usage::accounts::{AccountOrigin, OriginKind, inventory};

    fn existing_accounts(origin: &AccountOrigin, user_home: &Path) -> Vec<PathBuf> {
        inventory(std::slice::from_ref(origin), Some(user_home))
            .into_iter()
            .map(|account| account.config_dir)
            .filter(|dir| dir.is_dir())
            .collect()
    }

    #[test]
    fn a_fixture_process_never_finds_the_developer_agent_accounts() {
        let user_home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(user_home.path().join(".claude").join("projects")).unwrap();
        std::fs::create_dir_all(user_home.path().join(".codex").join("sessions")).unwrap();
        let fixture = tempfile::tempdir().unwrap();
        let mut origin = AccountOrigin {
            kind: OriginKind::Default,
            name: "default".into(),
            agent: None,
            env: BTreeMap::new(),
        };
        assert_eq!(
            existing_accounts(&origin, user_home.path()).len(),
            2,
            "an inherited environment finds the developer's Claude and Codex accounts"
        );
        origin.env = fixture_agent_accounts(fixture.path())
            .into_iter()
            .map(|(key, dir)| (key.to_string(), dir.display().to_string()))
            .collect();
        assert_eq!(
            existing_accounts(&origin, user_home.path()),
            Vec::<PathBuf>::new()
        );
        for (_, dir) in fixture_agent_accounts(fixture.path()) {
            assert!(dir.starts_with(fixture.path()));
        }
    }
}
