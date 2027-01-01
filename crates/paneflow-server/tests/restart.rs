use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::{OWNER_LOCK_FILE_NAME, OwnerLock};
use paneflow_host::manifest::manifest_path;
use paneflow_host::process::ProcessIdentity;
use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, SessionSummary};
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);
const CLAUDE_ID: &str = "1570bc62-1832-49e2-b3aa-391808fc2081";
const CODEX_ID: &str = "2570bc62-1832-49e2-b3aa-391808fc2082";

struct Server {
    home: PathBuf,
    child: Option<Child>,
}

impl Server {
    fn start(home: &Path, flags: &[&str], env: &[(&str, String)]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(home)
            .arg("serve")
            .args(flags)
            .envs(env.iter().map(|(name, value)| (*name, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(
                std::fs::File::options()
                    .create(true)
                    .append(true)
                    .open(home.join("server.err"))
                    .unwrap(),
            )
            .spawn()
            .unwrap();
        Self {
            home: home.to_path_buf(),
            child: Some(child),
        }
    }

    fn link(&self) -> Link {
        let endpoint = paneflow_home::host_endpoint_path(&self.home);
        until("the server answers", || {
            Link::open_with_channel(&endpoint, LinkHello::new("app", "restart", "0"))
                .ok()
                .map(|(link, _)| link)
        })
    }

    fn host(&self) -> HostClient {
        let endpoint = paneflow_home::host_endpoint_path(&self.home);
        until("the host answers", || {
            HostClient::connect(&endpoint, &ClientHello::local("restart")).ok()
        })
    }

    fn row(&self, session: &str) -> SessionSummary {
        let session = serde_json::from_value(json!(session)).unwrap();
        self.host().inspect(&session).unwrap()
    }

    fn live(&self, session: &str) -> SessionSummary {
        until("the terminal runs", || {
            Some(self.row(session)).filter(|row| row.live)
        })
    }

    fn kill(mut self) {
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = self.host().shut_down(json!({"force": true, "save": true}));
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn call(link: &Link, method: &str, params: Value) -> Value {
    link.call(method, params, PATIENCE)
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn state(link: &Link) -> Value {
    call(link, "layout.view", json!({}))["view"]["state"].take()
}

fn shell() -> &'static str {
    if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }
}

fn configured(config: &Value) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let mut all = json!({"default_shell": shell(), "shell_integration": false});
    all.as_object_mut()
        .unwrap()
        .extend(config.as_object().unwrap().clone());
    std::fs::write(home.path().join("paneflow.json"), all.to_string()).unwrap();
    home
}

fn sets(home: &Path, settings: &Value) {
    let path = home.join("paneflow.json");
    let mut all: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    all.as_object_mut()
        .unwrap()
        .extend(settings.as_object().unwrap().clone());
    std::fs::write(path, all.to_string()).unwrap();
}

fn shell_that_cannot_start(folder: &Path) -> PathBuf {
    let shell = folder.join(if cfg!(windows) { "own.exe" } else { "own" });
    std::fs::write(&shell, "#!/no/such/interpreter\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    shell
}

fn delays_its_start(home: &Path, session: &str, delay_ms: &str) {
    let id = serde_json::from_value(json!(session)).unwrap();
    let manifest = manifest_path(home, &id);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    record["launch"]["env"]["PANEFLOW_TEST_SPAWN_DELAY_MS"] = json!(delay_ms);
    std::fs::write(&manifest, record.to_string()).unwrap();
}

fn workspace(link: &Link, cwd: &Path) -> (u64, u64) {
    call(link, "workspace.create", json!({"name": "w", "cwd": cwd}));
    let made = state(link)["workspaces"][0].take();
    (
        made["id"].as_u64().unwrap(),
        made["tabs"][0]["root"]["surface"]["id"].as_u64().unwrap(),
    )
}

fn split(link: &Link, beside: u64, env: Value) -> (u64, String) {
    let made = call(
        link,
        "surface.split",
        json!({"surface_id": beside, "direction": "vertical", "env": env}),
    );
    let surface = made["surface_id"].as_u64().unwrap();
    (surface, session(link, surface))
}

fn described(link: &Link, surface: u64) -> Value {
    call(link, "surface.describe", json!({"surface_id": surface}))["surface"].take()
}

fn is_closed(link: &Link, surface: u64) -> bool {
    link.call("surface.describe", json!({"surface_id": surface}), PATIENCE)
        .is_err()
}

fn session(link: &Link, surface: u64) -> String {
    until("the terminal is bound", || {
        described(link, surface)["session"]
            .as_str()
            .map(str::to_string)
    })
}

fn saved(home: &Path, surface: u64) -> Option<PathBuf> {
    let versions = paneflow_home::surface_states_dir_in(home)
        .join(surface.to_string())
        .join("session");
    std::fs::read_dir(versions)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            Some((
                entry.file_name().to_str()?.parse::<u64>().ok()?,
                entry.path(),
            ))
        })
        .filter(|(_, version)| version.join("record.json").is_file())
        .max_by_key(|(version, _)| *version)
        .map(|(_, path)| path)
}

#[test]
fn a_killed_server_shows_the_layout_first_then_every_terminal_beside_a_slow_one_and_a_lost_one() {
    let home = configured(&json!({}));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (workspace, first) = workspace(&link, home.path());
    let first_session = session(&link, first);
    let slow_env = json!({"PANEFLOW_TEST_SPAWN_DELAY_MS": "4000"});
    let (slow, slow_session) = split(&link, first, slow_env);
    let (lost, lost_session) = split(&link, first, json!({}));
    let aside = call(
        &link,
        "surface.create",
        json!({"variant": "terminal", "detached": true, "workspace_id": workspace,
            "options": {"cwd": folder}}),
    );
    let aside_surface = aside["surface_id"].as_u64().unwrap();
    let aside_session = aside["session"].as_str().unwrap().to_string();
    server.live(&aside_session);
    call(
        &link,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    for surface in [first, slow, lost, aside_surface] {
        until("each terminal is saved", || saved(home.path(), surface));
    }
    call(
        &link,
        "surface.own",
        json!({"session": first_session, "mode": "take", "preferred_size":
            {"cols": 101, "rows": 33, "cell": {"width": 10, "height": 20}}}),
    );
    let look = json!({"foreground": [250, 200, 10], "background": [16, 32, 48],
        "cursor": [1, 2, 3], "palette": vec![[0, 0, 0]; 256], "dark": true});
    call(
        &link,
        "session.appearance",
        json!({"session": first_session, "appearance": look}),
    );
    let kept_look = || {
        let look = std::fs::read(saved(home.path(), first)?.join("look.json")).ok()?;
        let look: Value = serde_json::from_slice(&look).ok()?;
        (look["appearance"]["background"] == json!([16, 32, 48])).then_some(())
    };
    until("the colors are saved", kept_look);
    until("the size is saved", || {
        let record = saved(home.path(), first)?.join("record.json");
        let record: Value = serde_json::from_slice(&std::fs::read(record).ok()?).ok()?;
        (record["launch"]["cols"] == 101 && record["launch"]["rows"] == 33).then_some(())
    });
    until("the copies before are replaced", || {
        (session_versions(home.path()).len() == 4).then_some(())
    });
    let before = state(&link);
    link.close();
    server.kill();
    let lost_id = serde_json::from_value(json!(lost_session)).unwrap();
    std::fs::remove_file(manifest_path(home.path(), &lost_id)).unwrap();

    let server = Server::start(
        home.path(),
        &["--restore"],
        &[
            ("PANEFLOW_TEST_RESTORE_WAIT_MS", "3000".into()),
            ("PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS", "200".into()),
        ],
    );
    let link = server.link();
    assert_eq!(state(&link), before);
    let waiting = server.row(&slow_session);
    assert!(!waiting.live && waiting.pending_launch, "{waiting:?}");
    let row = server.live(&first_session);
    server.live(&lost_session);
    assert_eq!(
        (row.manifest.launch.cols, row.manifest.launch.rows),
        (101, 33)
    );
    let row = server.live(&aside_session);
    assert_eq!(Path::new(&row.manifest.cwd).canonicalize().unwrap(), folder);
    assert!(!server.row(&slow_session).live);
    until("the slow terminal ends up running and says so", || {
        (server.row(&slow_session).live && described(&link, slow)["availability"].is_null())
            .then_some(())
    });
    until("the colors stay", kept_look);
    link.close();
    server.stop();
}

#[test]
fn a_terminal_that_cannot_start_reads_as_starting_until_it_is_closed() {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, home.path());
    let session = session(&link, surface);
    server.live(&session);
    link.close();
    server.stop();
    let broken = shell_that_cannot_start(home.path());
    sets(home.path(), &json!({"default_shell": broken}));

    let server = Server::start(home.path(), &["--restore"], &[]);
    let link = server.link();
    until("the terminal is closed", || {
        let read = link.call("surface.read", json!({"session": session}), PATIENCE);
        let is_starting = matches!(&read, Err(error) if error.reason() == Some("launch_pending"));
        if let Ok(shown) = link.call("surface.describe", json!({"surface_id": surface}), PATIENCE) {
            assert!(shown["surface"]["availability"].is_null(), "{shown}");
        }
        (!is_starting && is_closed(&link, surface)).then_some(())
    });
    link.close();
    server.stop();
}

#[test]
fn a_terminal_too_slow_to_start_is_closed_beside_the_others() {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let first_session = session(&link, first);
    let (slow, slow_session) = split(&link, first, json!({}));
    for session in [&first_session, &slow_session] {
        server.live(session);
    }
    link.close();
    server.stop();
    delays_its_start(home.path(), &slow_session, "20000");

    let server = Server::start(
        home.path(),
        &["--restore"],
        &[("PANEFLOW_TEST_RESTORE_WAIT_MS", "1000".into())],
    );
    let link = server.link();
    until("the slow terminal is closed", || {
        is_closed(&link, slow).then_some(())
    });
    server.live(&first_session);
    assert!(!is_closed(&link, first));
    let slow_id = serde_json::from_value(json!(slow_session)).unwrap();
    until("nothing of the slow terminal is left", || {
        let known = server.host().inspect(&slow_id);
        known
            .map_or(true, |row| !row.live && !row.pending_launch)
            .then_some(())
    });
    link.close();
    server.stop();
}

#[test]
fn a_terminal_stopped_while_it_starts_again_is_not_tried_again() {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, home.path());
    let session = session(&link, surface);
    server.live(&session);
    link.close();
    server.stop();
    delays_its_start(home.path(), &session, "8000");

    let server = Server::start(
        home.path(),
        &["--restore"],
        &[("PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS", "200".into())],
    );
    let link = server.link();
    until("the terminal starts", || {
        server.row(&session).launch_operation.map(drop)
    });
    let generation = server.row(&session).manifest.generation;
    let _ = link.call("session.stop", json!({"session": session}), PATIENCE);
    let row = until("the terminal is stopped", || {
        Some(server.row(&session)).filter(|row| !row.live && !row.pending_launch)
    });
    assert_eq!(row.manifest.generation, generation);
    std::thread::sleep(Duration::from_secs(4));
    let row = server.row(&session);
    assert!(!row.live && !row.pending_launch, "{row:?}");
    assert_eq!(row.manifest.generation, generation);
    assert!(!is_closed(&link, surface));
    link.close();
    server.stop();
}

#[test]
fn a_terminal_the_server_has_no_trace_of_starts_again_in_its_folder_or_at_home() {
    let home = configured(&json!({}));
    let folders = tempfile::tempdir().unwrap();
    let folder = folders.path().canonicalize().unwrap();
    let gone = folder.join("gone");
    std::fs::create_dir(&gone).unwrap();
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (workspace, first) = workspace(&link, &folder);
    let lost = [(first, &folder), (0, &gone)].map(|(surface, folder)| {
        let surface = if surface == 0 {
            call(
                &link,
                "surface.create",
                json!({"variant": "terminal", "detached": true, "workspace_id": workspace,
                    "options": {"cwd": folder}}),
            )["surface_id"]
                .as_u64()
                .unwrap()
        } else {
            surface
        };
        let id = session(&link, surface);
        server.live(&id);
        until("the terminal is saved", || saved(home.path(), surface));
        (surface, id)
    });
    let before = state(&link);
    link.close();
    server.stop();
    std::fs::remove_dir(&gone).unwrap();
    for (surface, id) in &lost {
        let id = serde_json::from_value(json!(id)).unwrap();
        std::fs::remove_file(manifest_path(home.path(), &id)).unwrap();
        let copies = paneflow_home::surface_states_dir_in(home.path()).join(surface.to_string());
        std::fs::remove_dir_all(copies).unwrap();
    }

    let server = Server::start(home.path(), &["--restore"], &[]);
    let link = server.link();
    let rows = lost.each_ref().map(|(_, id)| server.live(id));
    assert_eq!(state(&link), before);
    let started_in = |row: &SessionSummary| Path::new(&row.manifest.cwd).canonicalize().unwrap();
    assert_eq!(started_in(&rows[0]), folder);
    assert_eq!(
        started_in(&rows[1]),
        std::env::home_dir().unwrap().canonicalize().unwrap()
    );
    for (surface, _) in &lost {
        assert!(described(&link, *surface)["availability"].is_null());
    }
    link.close();
    server.stop();
}

#[test]
fn a_terminal_that_cannot_start_comes_back_with_the_default_shell_or_is_closed() {
    let home = configured(&json!({}));
    let tools = tempfile::tempdir().unwrap();
    let own_shell = shell_that_cannot_start(tools.path());
    let real = if cfg!(windows) {
        PathBuf::from(std::env::var("ComSpec").unwrap())
    } else {
        PathBuf::from("/bin/sh")
    };
    std::fs::copy(&real, &own_shell).unwrap();
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, beside) = workspace(&link, home.path());
    let shown_with = |shell: &Path| {
        call(
            &link,
            "surface.create",
            json!({"variant": "terminal.shell", "surface_id": beside, "direction": "vertical",
                "options": {"shell": shell}}),
        )
    };
    let first = shown_with(&real)["surface_id"].as_u64().unwrap();
    let first_session = session(&link, first);
    let made = shown_with(&own_shell);
    let broken = made["surface_id"].as_u64().unwrap();
    let broken_session = session(&link, broken);
    server.live(&broken_session);
    link.close();
    server.stop();
    std::fs::remove_file(&own_shell).unwrap();
    shell_that_cannot_start(tools.path());

    let server = Server::start(home.path(), &["--restore"], &[]);
    let link = server.link();
    server.live(&first_session);
    let row = server.live(&broken_session);
    assert_ne!(Path::new(&row.manifest.launch.shell), own_shell);
    until("the terminal is available", || {
        described(&link, broken)["availability"]
            .is_null()
            .then_some(())
    });
    link.close();
    server.stop();

    sets(home.path(), &json!({"default_shell": own_shell}));
    let server = Server::start(home.path(), &["--restore"], &[]);
    let link = server.link();
    until("the terminal is closed", || {
        is_closed(&link, broken).then_some(())
    });
    server.live(&first_session);
    assert!(!is_closed(&link, first));
    link.close();
    server.stop();
}

struct Agents {
    tools: tempfile::TempDir,
}

impl Agents {
    fn new() -> Self {
        let tools = tempfile::tempdir().unwrap();
        for name in ["claude", "codex", "fx"] {
            let log = tools.path().join(format!("{name}.log"));
            #[cfg(windows)]
            std::fs::write(
                tools.path().join(format!("{name}.cmd")),
                format!("@echo {name} %* in %CD%>>\"{}\"\r\n", log.display()),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let program = tools.path().join(name);
                let script = format!(
                    "#!/bin/sh\necho {name} \"$@\" in \"$PWD\" >>'{}'\n",
                    log.display()
                );
                std::fs::write(&program, script).unwrap();
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        Self { tools }
    }

    #[cfg(windows)]
    fn shell_that_ends(&self) -> PathBuf {
        let program = self.tools.path().join("ends.cmd");
        std::fs::write(&program, "@ping -n 4 127.0.0.1 >nul\r\n@exit\r\n").unwrap();
        program
    }

    #[cfg(unix)]
    fn shell_that_ends(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = self.tools.path().join("ends");
        std::fs::write(&program, "#!/bin/sh\nsleep 3\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    fn path(&self) -> String {
        let known = std::env::var_os("PATH").unwrap_or_default();
        std::env::join_paths(
            std::iter::once(self.tools.path().to_path_buf()).chain(std::env::split_paths(&known)),
        )
        .unwrap()
        .into_string()
        .unwrap()
    }

    fn started(&self) -> Vec<String> {
        let mut lines: Vec<String> = ["claude", "codex", "fx"]
            .iter()
            .map(|name| self.tools.path().join(format!("{name}.log")))
            .flat_map(|log| {
                let text = std::fs::read_to_string(log).unwrap_or_default();
                text.lines().map(str::to_string).collect::<Vec<_>>()
            })
            .map(|line| line.trim().to_string())
            .collect();
        lines.sort();
        lines
    }
}

struct Older {
    home: tempfile::TempDir,
    folders: tempfile::TempDir,
    agents: Agents,
    sessions: Vec<String>,
}

impl Older {
    fn saved(config: &Value, conversations: &[(&str, &str, &str)]) -> Self {
        let home = configured(config);
        let folders = tempfile::tempdir().unwrap();
        let agents = Agents::new();
        let server = Server::start(home.path(), &[], &[("PATH", agents.path())]);
        let mut sessions = Vec::new();
        let surfaces: Vec<Value> = conversations
            .iter()
            .map(|(runtime, id, folder)| {
                let folder = folders.path().join(folder);
                std::fs::create_dir_all(&folder).unwrap();
                let made = server
                    .host()
                    .call(
                        "session.create",
                        json!({"shell": shell(), "cwd": folders.path(), "cols": 200, "rows": 30}),
                    )
                    .unwrap();
                let session = made["session"].as_str().unwrap().to_string();
                sessions.push(session.clone());
                json!({"type": "pane", "surfaces": [{"surface_type": "terminal", "session": session,
                    "agent_session": {"runtime": runtime, "id": id, "cwd": folder}}]})
            })
            .collect();
        server.stop();
        for file in ["state.db", "state.db-wal", "state.db-shm"] {
            let _ = std::fs::remove_file(home.path().join(file));
        }
        let _ = std::fs::remove_dir_all(paneflow_home::surface_states_dir_in(home.path()));
        let layout = json!({"version": 3, "active_workspace": 0, "workspaces": [{
            "title": "older", "cwd": folders.path(), "tabs": [{"layout": {"type": "split",
                "direction": "vertical", "ratios": vec![1.0 / surfaces.len() as f64; surfaces.len()],
                "children": surfaces}}]}]});
        std::fs::write(home.path().join("session.json"), layout.to_string()).unwrap();
        Self {
            home,
            folders,
            agents,
            sessions,
        }
    }

    fn start(&self) -> Server {
        let server = Server::start(
            self.home.path(),
            &["--restore"],
            &[("PATH", self.agents.path())],
        );
        for session in &self.sessions {
            server.live(session);
        }
        server
    }

    fn folder(&self, name: &str) -> String {
        let folder = self.folders.path().join(name);
        let folder = folder.canonicalize().unwrap().display().to_string();
        folder.trim_start_matches(r"\\?\").to_string()
    }

    fn settles_at(&self, server: &Server, expected: usize) -> Vec<String> {
        let deadline = Instant::now() + PATIENCE;
        while self.agents.started().len() < expected {
            if Instant::now() >= deadline {
                let shown: Vec<_> = self
                    .sessions
                    .iter()
                    .map(|session| {
                        let session = serde_json::from_value(json!(session)).unwrap();
                        server.host().text(&session).map(|shown| shown.text)
                    })
                    .collect();
                panic!("{:?} beside {shown:?}", self.agents.started());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(4));
        self.agents.started()
    }
}

#[test]
fn conversations_of_0_20_open_again_exactly_once() {
    let older = Older::saved(
        &json!({}),
        &[
            ("com.anthropic.claude-code", CLAUDE_ID, "claude"),
            ("com.openai.codex", CODEX_ID, "codex"),
            ("sh.fx.cli", "", "fx"),
            ("com.anthropic.claude-code", CLAUDE_ID, "again"),
            ("com.anthropic.claude-code", "last; exit", "invalid"),
            ("sh.fx.cli", "", "shared"),
            ("sh.fx.cli", "", "shared"),
        ],
    );
    let mut expected = vec![
        format!("claude --resume {CLAUDE_ID} in {}", older.folder("claude")),
        format!(
            "codex -c check_for_update_on_startup=false resume {CODEX_ID} in {}",
            older.folder("codex")
        ),
    ];
    if cfg!(unix) {
        expected.push(format!("fx --continue in {}", older.folder("fx")));
    }
    for _ in 0..2 {
        let server = older.start();
        let started = older.settles_at(&server, expected.len());
        assert_eq!(started, expected);
        for session in &older.sessions {
            let row = server.row(session);
            assert!(row.manifest.program_resume.records().is_empty(), "{row:?}");
        }
        server.stop();
    }
}

#[test]
fn conversations_of_0_20_stay_closed_when_the_user_turned_them_off() {
    let older = Older::saved(
        &json!({"agents": {"restore_conversations": false}}),
        &[
            ("com.anthropic.claude-code", CLAUDE_ID, "claude"),
            ("com.openai.codex", CODEX_ID, "codex"),
        ],
    );
    let server = older.start();
    assert_eq!(older.settles_at(&server, 0), Vec::<String>::new());
    server.stop();
}

#[test]
fn a_conversation_whose_terminal_is_gone_opens_when_a_window_creates_the_terminal() {
    let older = Older::saved(
        &json!({}),
        &[("com.anthropic.claude-code", CLAUDE_ID, "claude")],
    );
    let session = &older.sessions[0];
    let id = serde_json::from_value(json!(session)).unwrap();
    std::fs::remove_file(manifest_path(older.home.path(), &id)).unwrap();
    let expected = [format!(
        "claude --resume {CLAUDE_ID} in {}",
        older.folder("claude")
    )];
    for _ in 0..2 {
        let server = Server::start(
            older.home.path(),
            &["--restore"],
            &[("PATH", older.agents.path())],
        );
        let link = server.link();
        call(&link, "layout.attach", json!({"client": "window"}));
        let shown = state(&link);
        let surface =
            shown["workspaces"][0]["tabs"][0]["root"]["children"][0]["node"]["surface"]["id"]
                .as_u64()
                .unwrap_or_else(|| panic!("{shown}"));
        call(
            &link,
            "layout.launch",
            json!({"surface_id": surface, "session": session, "cwd": older.folders.path(),
                "cols": 200, "rows": 30}),
        );
        server.live(session);
        assert_eq!(older.settles_at(&server, 1), expected);
        link.close();
        server.stop();
    }
}

fn session_versions(home: &Path) -> Vec<PathBuf> {
    let list = |folder: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect()
    };
    let mut found: Vec<PathBuf> = list(&paneflow_home::surface_states_dir_in(home))
        .iter()
        .flat_map(|surface| list(&surface.join("session")))
        .collect();
    found.sort();
    found
}

fn record_in(copy: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(copy.join("record.json")).ok()?).ok()
}

fn named(home: &Path, surface: u64) -> PathBuf {
    let version: i64 = database(home)
        .query_row(
            "SELECT version FROM surface_states WHERE surface = ?1 AND part = 'session'",
            [surface.cast_signed()],
            |row| row.get(0),
        )
        .unwrap();
    paneflow_home::surface_states_dir_in(home)
        .join(surface.to_string())
        .join("session")
        .join(version.to_string())
}

fn apart_from_its_run(record: &Value) -> serde_json::Map<String, Value> {
    let mut kept = record.as_object().unwrap().clone();
    for of_the_run in [
        "title",
        "last_hook",
        "hook_revision",
        "generation_started_at_ms",
        "declared_status",
        "program_status_capable",
        "program_status_reported",
        "facts",
        "runtime",
        "final_output",
        "updated_at_ms",
    ] {
        kept.remove(of_the_run);
    }
    kept
}

struct Withheld {
    file: PathBuf,
    #[cfg(windows)]
    held: std::fs::File,
    #[cfg(unix)]
    aside: PathBuf,
}

#[cfg(windows)]
impl Withheld {
    fn new(file: PathBuf, _: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 4;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_DELETE)
            .open(&file)
            .unwrap();
        Self { file, held }
    }

    fn give_back(self) {
        assert!(self.file.exists());
        drop(self.held);
    }
}

#[cfg(unix)]
impl Withheld {
    fn new(file: PathBuf, home: &Path) -> Self {
        let aside = home.join("record.aside");
        std::fs::hard_link(&file, &aside).unwrap();
        let folder = home.join("record.folder");
        std::os::unix::fs::symlink(home, &folder).unwrap();
        std::fs::rename(&folder, &file).unwrap();
        Self { file, aside }
    }

    fn give_back(self) {
        std::fs::rename(&self.aside, &self.file).unwrap();
    }
}

#[test]
fn a_stop_writes_no_new_copy_of_a_terminal_that_only_ends_with_the_server() {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, home.path());
    let id = session(&link, surface);
    let before = until("the running terminal is saved", || {
        let row = serde_json::to_value(server.live(&id).manifest).unwrap();
        let copy = saved(home.path(), surface)?;
        let record = record_in(&copy)?;
        apart_from_its_run(&record)
            .iter()
            .all(|(name, value)| row[name] == *value)
            .then_some((copy, record))
    });
    link.close();
    server.stop();
    let copy = named(home.path(), surface);
    assert_eq!(session_versions(home.path()), std::slice::from_ref(&copy));
    let after = record_in(&copy).unwrap();
    assert_eq!(after["lifecycle"]["state"], "running", "{after}");
    assert!(copy == before.0 || after != before.1, "{after}");
}

fn database(home: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(paneflow_home::state_database_path_in(home)).unwrap()
}

fn waiting_conversations(home: &Path) -> i64 {
    database(home)
        .query_row("SELECT count(*) FROM conversations", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_conversation_that_cannot_be_erased_is_never_typed_and_opens_once_when_it_can() {
    let older = Older::saved(
        &json!({}),
        &[("com.anthropic.claude-code", CLAUDE_ID, "claude")],
    );
    Server::start(older.home.path(), &[], &[]).stop();
    assert_eq!(waiting_conversations(older.home.path()), 1);
    database(older.home.path())
        .execute_batch(
            "CREATE TRIGGER full BEFORE DELETE ON conversations BEGIN SELECT RAISE(FAIL, 'disk is full'); END;",
        )
        .unwrap();
    for _ in 0..3 {
        let server = older.start();
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(older.settles_at(&server, 0), Vec::<String>::new());
        server.stop();
        assert_eq!(waiting_conversations(older.home.path()), 1);
    }
    database(older.home.path())
        .execute_batch("DROP TRIGGER full;")
        .unwrap();
    for _ in 0..2 {
        let server = older.start();
        assert_eq!(older.settles_at(&server, 1).len(), 1);
        server.stop();
        assert_eq!(waiting_conversations(older.home.path()), 0);
    }
}

#[test]
fn a_conversation_whose_terminal_ends_before_the_typing_opens_at_the_next_start() {
    let older = Older::saved(
        &json!({}),
        &[("com.anthropic.claude-code", CLAUDE_ID, "claude")],
    );
    let session = &older.sessions[0];
    let ends = older.agents.shell_that_ends();
    sets(older.home.path(), &json!({"default_shell": ends}));
    let server = older.start();
    until("the terminal ends", || {
        (!server.row(session).live).then_some(())
    });
    until("the typing is refused", || {
        std::fs::read_to_string(older.home.path().join("server.err"))
            .unwrap()
            .contains("is not open again yet")
            .then_some(())
    });
    assert_eq!(older.agents.started(), Vec::<String>::new());
    server.stop();
    assert_eq!(waiting_conversations(older.home.path()), 1);

    sets(older.home.path(), &json!({"default_shell": shell()}));
    let server = older.start();
    assert_eq!(older.settles_at(&server, 1).len(), 1);
    server.stop();
}

fn sessions_in(layout: &Value, found: &mut Vec<String>) {
    match layout {
        Value::Array(all) => all.iter().for_each(|one| sessions_in(one, found)),
        Value::Object(fields) => {
            for (name, value) in fields {
                match value.as_str().filter(|_| name == "session") {
                    Some(session) => found.push(session.to_string()),
                    None => sessions_in(value, found),
                }
            }
        }
        _ => {}
    }
}

#[test]
fn twelve_blocked_terminals_hold_back_none_of_the_others() {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    for _ in 0..13 {
        split(&link, first, json!({}));
    }
    let mut shown = Vec::new();
    sessions_in(&state(&link)["workspaces"][0]["tabs"], &mut shown);
    assert_eq!(shown.len(), 14);
    link.close();
    server.stop();
    let (blocked, sound) = shown.split_at(12);
    for session in blocked {
        let id = serde_json::from_value(json!(session)).unwrap();
        let manifest = manifest_path(home.path(), &id);
        let mut record: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        record["launch"]["env"]["PANEFLOW_TEST_SPAWN_DELAY_MS"] = json!("30000");
        std::fs::write(&manifest, record.to_string()).unwrap();
    }
    let server = Server::start(
        home.path(),
        &["--restore"],
        &[
            ("PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS", "500".into()),
            ("PANEFLOW_TEST_LAUNCH_ADMISSION_DEADLINE_MS", "100".into()),
        ],
    );
    for session in sound {
        server.live(session);
    }
    for session in blocked {
        let row = server.row(session);
        assert!(!row.live && row.pending_launch, "{row:?}");
    }
    server.kill();
}

#[test]
fn a_conversation_typed_after_the_server_stopped_waiting_is_not_opened_again() {
    let older = Older::saved(
        &json!({}),
        &[("com.anthropic.claude-code", CLAUDE_ID, "claude")],
    );
    let id = serde_json::from_value(json!(older.sessions[0])).unwrap();
    let manifest = manifest_path(older.home.path(), &id);
    let set_delay = |delay: Value| {
        let mut record: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        record["launch"]["env"]["PANEFLOW_TEST_INPUT_DELAY_MS"] = delay;
        std::fs::write(&manifest, record.to_string()).unwrap();
    };
    set_delay(json!("12000"));
    let expected = [format!(
        "claude --resume {CLAUDE_ID} in {}",
        older.folder("claude")
    )];
    for _ in 0..2 {
        let server = older.start();
        assert_eq!(older.settles_at(&server, 1), expected);
        server.stop();
        set_delay(json!("0"));
    }
    assert_eq!(waiting_conversations(older.home.path()), 0);
}

#[test]
fn a_saved_copy_that_cannot_be_read_yet_is_neither_replaced_nor_lost() {
    for host_forgets_it in [true, false] {
        let home = configured(&json!({}));
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let server = Server::start(home.path(), &[], &[]);
        let link = server.link();
        let (_, first) = workspace(&link, &folder);
        let id = session(&link, first);
        server.live(&id);
        let look = json!({"foreground": [250, 200, 10], "background": [16, 32, 48],
            "cursor": [1, 2, 3], "palette": vec![[0, 0, 0]; 256], "dark": true});
        call(
            &link,
            "session.appearance",
            json!({"session": id, "appearance": look}),
        );
        let background = || {
            let look = std::fs::read(saved(home.path(), first)?.join("look.json")).ok()?;
            let look: Value = serde_json::from_slice(&look).ok()?;
            Some(look["appearance"]["background"].clone())
        };
        let kept_colors = || (background()? == json!([16, 32, 48])).then_some(());
        until("the colors are saved", kept_colors);
        link.close();
        server.stop();
        let copy = named(home.path(), first);
        let record = Withheld::new(copy.join("record.json"), home.path());
        if host_forgets_it {
            let id = serde_json::from_value(json!(id)).unwrap();
            std::fs::remove_file(manifest_path(home.path(), &id)).unwrap();
        }

        let server = Server::start(home.path(), &["--restore"], &[]);
        let link = server.link();
        if host_forgets_it {
            let shown = described(&link, first)["availability"].take();
            assert_eq!(shown["reason"], "restore_failed", "{shown}");
            call(&link, "layout.attach", json!({"client": "window"}));
            let refused = link
                .call(
                    "layout.launch",
                    json!({"surface_id": first, "session": id, "cwd": home.path(),
                        "cols": 80, "rows": 24}),
                    PATIENCE,
                )
                .unwrap_err()
                .to_string();
            assert!(refused.contains("record.json"), "{refused}");
            let not_stopped = link
                .call("session.stop", json!({"session": id}), PATIENCE)
                .unwrap_err()
                .to_string();
            assert!(not_stopped.contains("record.json"), "{not_stopped}");
        } else {
            server.live(&id);
            call(&link, "layout.attach", json!({"client": "window"}));
            call(
                &link,
                "layout.launch",
                json!({"surface_id": first, "session": id, "cwd": home.path(),
                    "cols": 80, "rows": 24}),
            );
        }
        std::thread::sleep(Duration::from_secs(6));
        assert_eq!(session_versions(home.path()), std::slice::from_ref(&copy));
        record.give_back();
        let session = serde_json::from_value(json!(id)).unwrap();
        let row = until("the terminal runs", || {
            server.host().inspect(&session).ok().filter(|row| row.live)
        });
        assert_eq!(Path::new(&row.manifest.cwd).canonicalize().unwrap(), folder);
        until("the copy is read, then a new one replaces it", || {
            (saved(home.path(), first)? != copy).then_some(())
        });
        until("the colors stay", kept_colors);
        assert!(described(&link, first)["availability"].is_null());
        link.close();
        server.stop();
    }
}

#[test]
fn no_start_takes_the_place_of_a_terminal_whose_saved_copy_is_not_read_yet() {
    let home = configured(&json!({}));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, &folder);
    let id = session(&link, surface);
    server.live(&id);
    until("the terminal is saved", || saved(home.path(), surface));
    link.close();
    server.stop();
    let copy = named(home.path(), surface);
    let record = Withheld::new(copy.join("record.json"), home.path());
    let known = serde_json::from_value(json!(id)).unwrap();
    std::fs::remove_file(manifest_path(home.path(), &known)).unwrap();

    let server = Server::start(home.path(), &["--restore"], &[]);
    let link = server.link();
    let fresh = paneflow_config::schema::SessionId::new();
    let terminal = json!({"shell": shell(), "cwd": home.path(), "cols": 80, "rows": 24});
    let start = |method: &str, named: Value| {
        let mut params = terminal.clone();
        params
            .as_object_mut()
            .unwrap()
            .extend(named.as_object().unwrap().clone());
        let mut host = server.host();
        host.call(method, params)
            .map(|started| started["session"].clone())
            .map_err(|error| error.to_string())
    };
    let asked = [
        (
            "session.create",
            json!({"session": fresh, "surface_id": surface}),
        ),
        (
            "session.create",
            json!({"session": id, "surface_id": surface}),
        ),
        ("session.create", json!({"session": id})),
        ("session.restart", json!({"session": id})),
        ("session.inspect", json!({"session": id})),
    ];
    let answers: Vec<_> = asked
        .iter()
        .map(|(method, named)| start(method, named.clone()))
        .collect();
    std::thread::sleep(Duration::from_secs(4));
    let during = session_versions(home.path());
    record.give_back();
    let row = until("the terminal runs again", || {
        server.host().inspect(&known).ok().filter(|row| row.live)
    });
    assert_eq!(Path::new(&row.manifest.cwd).canonicalize().unwrap(), folder);
    assert_eq!(session(&link, surface), id);
    assert_eq!(during, [copy]);
    for ((method, named), answer) in asked.iter().zip(answers) {
        let refused = answer.expect_err(method);
        assert!(
            refused.contains("record.json"),
            "{method} {named}: {refused}"
        );
    }
    assert!(server.host().inspect(&fresh).is_err());
    link.close();
    server.stop();
}

fn document_in(home: &Path) -> PathBuf {
    let document = home.join("notes.md");
    std::fs::write(&document, "# Restart marker\n").unwrap();
    document
}

fn shows_the_document(server: &Server, surface: u64) -> Value {
    let link = server.link();
    let shown = until("the document runs", || {
        Some(described(&link, surface)).filter(|shown| shown["live"] == true)
    });
    until("the document is read in its pane", || {
        let read = link
            .call(
                "surface.read",
                json!({"session": shown["session"]}),
                PATIENCE,
            )
            .ok()?;
        read["text"]
            .as_str()?
            .contains("Restart marker")
            .then_some(())
    });
    link.close();
    shown
}

#[test]
fn a_document_is_read_in_its_pane_after_every_way_to_start_again() {
    let home = configured(&json!({}));
    let document = document_in(home.path());
    let mut server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let made = call(
        &link,
        "surface.create",
        json!({"variant": "document.markdown", "options": {"path": document},
            "surface_id": first, "direction": "vertical", "label": "notes"}),
    );
    let surface = made["surface_id"].as_u64().unwrap();
    link.close();
    let before = shows_the_document(&server, surface);
    for flags in [&[][..], &["--restore"][..]] {
        server.stop();
        server = Server::start(home.path(), flags, &[]);
        assert_eq!(shows_the_document(&server, surface), before, "{flags:?}");
    }
    server.kill();
    let server = Server::start(home.path(), &["--restore"], &[]);
    assert_eq!(shows_the_document(&server, surface), before);
    server.stop();
}

#[test]
fn a_document_of_0_20_is_read_in_its_pane() {
    let home = configured(&json!({}));
    let document = document_in(home.path());
    let layout = json!({"version": 3, "active_workspace": 0, "workspaces": [{
        "title": "older", "cwd": home.path(), "tabs": [{"layout": {"type": "pane",
            "surfaces": [{"surface_type": "markdown", "path": document}]}}]}]});
    std::fs::write(home.path().join("session.json"), layout.to_string()).unwrap();
    let mut bound: Option<Value> = None;
    for has_lost_its_record in [false, false, true] {
        if let Some(session) = bound.clone().filter(|_| has_lost_its_record) {
            let session = serde_json::from_value(session).unwrap();
            std::fs::remove_file(manifest_path(home.path(), &session)).unwrap();
            std::fs::remove_dir_all(paneflow_home::surface_states_dir_in(home.path())).unwrap();
        }
        let server = Server::start(home.path(), &["--restore"], &[]);
        let link = server.link();
        let surface = state(&link)["workspaces"][0]["tabs"][0]["root"]["surface"]["id"]
            .as_u64()
            .unwrap();
        link.close();
        let shown = shows_the_document(&server, surface)["session"].take();
        assert_eq!(*bound.get_or_insert_with(|| shown.clone()), shown);
        server.stop();
    }
}

fn slow_disk(home: &Path) -> (PathBuf, Server) {
    let held = home.join("the-disk-is-slow");
    std::fs::write(&held, "").unwrap();
    let server = Server::start(
        home,
        &["--restore"],
        &[
            ("PANEFLOW_TEST_HELD_WRITES", held.display().to_string()),
            ("PANEFLOW_TEST_RESTORE_WAIT_MS", "1000".into()),
        ],
    );
    (held, server)
}

#[test]
fn a_home_is_left_as_it_is_once_its_lock_is_free() {
    const FILES: usize = 3000;
    let home = configured(&json!({}));
    let mut server = Server::start(home.path(), &["--restore=false"], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, home.path());
    server.live(&session(&link, surface));
    link.close();
    let host = paneflow_home::host_dir_in(home.path());
    let apart = until("the sessions are kept apart", || {
        std::fs::read_dir(&host)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("unsaved"))
            })
    });
    for file in 0..FILES {
        std::fs::write(apart.join(format!("{file}.left")), "").unwrap();
    }
    server
        .host()
        .shut_down(json!({"force": true, "save": true}))
        .unwrap();
    let owner = OwnerLock::acquire(home.path(), PATIENCE).unwrap();
    let left = std::fs::read_dir(&apart).map_or(0, |entries| entries.count());
    drop(owner);
    server.child.take().unwrap().wait().unwrap();
    assert_eq!(left, 0, "files the stopped server had not deleted yet");
}

#[test]
fn a_server_stops_on_a_disk_that_never_answers_and_writes_nothing_afterwards() {
    let home = configured(&json!({}));
    let held = home.path().join("the-disk-is-stuck");
    let mut owner = Command::new(shell())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = Server::start(
        home.path(),
        &["--exit-with", &owner.id().to_string()],
        &[
            ("PANEFLOW_TEST_HELD_WRITES", held.display().to_string()),
            ("PANEFLOW_TEST_SHUTDOWN_BUDGET_MS", "3000".into()),
        ],
    );
    let link = server.link();
    let (_, surface) = workspace(&link, home.path());
    let shown = session(&link, surface);
    server.live(&shown);
    until("the terminal is saved", || saved(home.path(), surface));
    link.close();
    std::fs::write(&held, "").unwrap();
    owner.kill().unwrap();
    owner.wait().unwrap();
    let mut stopped = server.child.take().unwrap();
    until("the server stops", || stopped.try_wait().unwrap());
    let manifest = manifest_of(home.path(), &shown);
    let before = std::fs::read(&manifest).unwrap();
    std::fs::remove_file(held).unwrap();
    drop(OwnerLock::acquire(home.path(), PATIENCE).unwrap());
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
}

#[test]
fn a_stop_ends_the_server_before_it_answers_even_when_its_home_was_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut server = Server::start(&home, &["--restore=false"], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, folder.path());
    server.live(&session(&link, surface));
    link.close();
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let process = ProcessIdentity::capture(server.child.as_ref().unwrap().id());
    std::fs::remove_file(paneflow_home::host_dir_in(&home).join(OWNER_LOCK_FILE_NAME)).unwrap();
    if cfg!(unix) {
        std::fs::remove_dir_all(&home).unwrap();
    }

    paneflow_host::bootstrap::stop_incompatible_host(&home, &endpoint, |_| {}).unwrap();
    let ended = !process.is_provably_live();
    let mut stopped = server.child.take().unwrap();
    assert!(ended, "the stop answered while the server ran");
    until("the server ends", || stopped.try_wait().unwrap());

    std::fs::create_dir_all(&home).unwrap();
    let next = Server::start(&home, &["--restore=false"], &[]);
    drop(next.host());
    next.stop();
}

fn manifest_of(home: &Path, session: &str) -> PathBuf {
    manifest_path(home, &serde_json::from_value(json!(session)).unwrap())
}

fn killed_with_a_terminal() -> (tempfile::TempDir, u64, String) {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, surface) = workspace(&link, home.path());
    let shown = session(&link, surface);
    server.live(&shown);
    until("the terminal is saved", || saved(home.path(), surface));
    link.close();
    server.kill();
    (home, surface, shown)
}

fn waits_for_the_disk(server: &Server, session: &str) {
    let row = until("the terminal waits for the disk", || {
        Some(server.row(session)).filter(|row| row.pending_launch)
    });
    assert!(!row.live, "{row:?}");
    assert_eq!(row.manifest.process, None, "nothing started yet");
    assert!(
        row.durability_error
            .as_deref()
            .is_some_and(|reason| reason.contains("once the disk has taken it")),
        "{row:?}"
    );
}

#[test]
fn a_server_on_a_slow_disk_serves_its_home_and_starts_its_terminals_once_they_are_written() {
    let (home, surface, kept) = killed_with_a_terminal();
    let (held, server) = slow_disk(home.path());
    let link = server.link();
    assert_eq!(session(&link, surface), kept);
    let (_, opened) = split(&link, surface, json!({}));
    waits_for_the_disk(&server, &opened);
    waits_for_the_disk(&server, &kept);
    assert!(!manifest_of(home.path(), &opened).exists());
    std::fs::remove_file(held).unwrap();
    for session in [&kept, &opened] {
        assert_eq!(server.live(session).durability_error, None);
        assert!(manifest_of(home.path(), session).exists());
    }
    link.close();
    server.stop();
}

#[test]
fn a_server_away_for_days_serves_its_home_on_a_slow_disk_and_starts_every_terminal() {
    const TERMINALS: usize = 13;
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let mut terminals = vec![(first, session(&link, first))];
    while terminals.len() < TERMINALS {
        terminals.push(split(&link, first, json!({})));
    }
    for (surface, shown) in &terminals {
        server.live(shown);
        until("the terminal is saved", || saved(home.path(), *surface));
    }
    link.close();
    server.stop();
    for (_, shown) in &terminals {
        let path = manifest_of(home.path(), shown);
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["updated_at_ms"] = json!(1);
        std::fs::write(&path, record.to_string()).unwrap();
    }
    let (held, server) = slow_disk(home.path());
    let link = server.link();
    for (surface, shown) in &terminals {
        assert_eq!(&session(&link, *surface), shown);
    }
    std::fs::remove_file(held).unwrap();
    for (_, shown) in &terminals {
        server.live(shown);
        assert!(manifest_of(home.path(), shown).exists());
    }
    link.close();
    server.stop();
}

#[test]
fn a_server_killed_on_a_slow_disk_leaves_every_terminal_it_accepted_to_the_next() {
    let (home, surface, kept) = killed_with_a_terminal();
    let on_disk = || std::fs::read(manifest_of(home.path(), &kept)).unwrap();
    let before = on_disk();
    let (held, server) = slow_disk(home.path());
    let link = server.link();
    let (added, opened) = split(&link, surface, json!({}));
    waits_for_the_disk(&server, &opened);
    waits_for_the_disk(&server, &kept);
    link.close();
    server.kill();
    assert_eq!(on_disk(), before);
    assert!(!manifest_of(home.path(), &opened).exists());
    std::fs::remove_file(held).unwrap();

    let server = Server::start(home.path(), &["--restore"], &[]);
    let link = server.link();
    server.live(&kept);
    assert_eq!(session(&link, surface), kept);
    assert_eq!(session(&link, added), opened);
    call(&link, "layout.attach", json!({"client": "window"}));
    call(
        &link,
        "layout.launch",
        json!({"surface_id": added, "session": opened, "cwd": home.path(),
            "cols": 80, "rows": 24}),
    );
    server.live(&opened);
    link.close();
    server.stop();
}

struct Recorder {
    folder: tempfile::TempDir,
}

impl Recorder {
    fn new() -> Self {
        let recorder = Self {
            folder: tempfile::tempdir().unwrap(),
        };
        let script = if cfg!(windows) {
            "@echo off\r\n>>\"%~dp0runs\" echo ran %*\r\nset /p held=\r\n"
        } else {
            "#!/bin/sh\n{ printf 'ran'; for arg; do printf ' \"%s\"' \"$arg\"; done; echo; } >> \"$(dirname \"$0\")/runs\"\nread -r held\n"
        };
        std::fs::write(recorder.program(), script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(recorder.program(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        recorder
    }

    fn program(&self) -> PathBuf {
        self.folder.path().join(if cfg!(windows) {
            "recorder.cmd"
        } else {
            "recorder"
        })
    }

    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.folder.path().join("runs"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim_end().to_string())
            .collect()
    }

    fn until_runs(&self, count: usize) -> Vec<String> {
        until("the program ran", || {
            Some(self.runs()).filter(|runs| runs.len() >= count)
        })
    }
}

const RECORDED_ARGUMENTS: [&str; 4] = ["two words", "", "it's", "--flag=a b"];

fn whole_run() -> String {
    let quoted = RECORDED_ARGUMENTS.map(|argument| {
        if cfg!(windows) && argument == "it's" {
            argument.to_string()
        } else {
            format!("\"{argument}\"")
        }
    });
    format!("ran {}", quoted.join(" "))
}

fn pane_that_runs(link: &Link, beside: u64, recorder: &Recorder) -> (u64, String) {
    let command: Vec<String> = std::iter::once(recorder.program().display().to_string())
        .chain(RECORDED_ARGUMENTS.map(str::to_string))
        .collect();
    let made = call(
        link,
        "surface.create",
        json!({
            "variant": "terminal.shell",
            "surface_id": beside,
            "direction": "vertical",
            "options": {"shell": "none", "command": command, "exit": {"on_completion": false}},
        }),
    );
    let surface = made["surface_id"].as_u64().unwrap();
    (surface, session(link, surface))
}

fn the_pane_is_a_shell_and_the_command_ran_once(
    server: &Server,
    session: &str,
    recorder: &Recorder,
) {
    let row = until("the pane starts again", || {
        Some(server.row(session)).filter(|row| row.live && row.manifest.generation.get() > 1)
    });
    let typed = format!(
        "echo typed>>\"{}\"\r",
        recorder.folder.path().join("runs").display()
    );
    server
        .host()
        .input(
            &row.manifest.session,
            row.manifest.generation,
            typed.as_bytes(),
        )
        .unwrap();
    assert_eq!(recorder.until_runs(2), [whole_run(), "typed".to_string()]);
    let opened = Path::new(&row.manifest.launch.shell).file_name();
    assert_eq!(opened, Path::new(shell()).file_name());
}

fn stopped_with_a_command(recorder: &Recorder) -> (tempfile::TempDir, String) {
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let (_, ran) = pane_that_runs(&link, first, recorder);
    assert_eq!(recorder.until_runs(1), [whole_run()]);
    server.live(&ran);
    link.close();
    server.stop();
    (home, ran)
}

#[test]
fn a_server_restart_opens_a_shell_where_a_command_ran_and_does_not_run_it_again() {
    let recorder = Recorder::new();
    let (home, ran) = stopped_with_a_command(&recorder);
    let server = Server::start(home.path(), &["--restore"], &[]);
    the_pane_is_a_shell_and_the_command_ran_once(&server, &ran, &recorder);
    server.stop();
}

#[test]
fn a_command_saved_without_its_arguments_is_not_run() {
    let recorder = Recorder::new();
    let (home, ran) = stopped_with_a_command(&recorder);
    let manifest = manifest_of(home.path(), &ran);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    record["launch"].as_object_mut().unwrap().remove("args");
    record["launch"]["shell"] = json!(recorder.program());
    std::fs::write(&manifest, record.to_string()).unwrap();
    let server = Server::start(home.path(), &["--restore"], &[]);
    the_pane_is_a_shell_and_the_command_ran_once(&server, &ran, &recorder);
    server.stop();
}

#[test]
fn a_restarted_pane_opens_a_shell_where_a_command_ran() {
    let recorder = Recorder::new();
    let home = configured(&json!({}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let (_, ran) = pane_that_runs(&link, first, &recorder);
    recorder.until_runs(1);
    server.live(&ran);
    call(&link, "session.stop", json!({"session": ran}));
    call(&link, "session.restart", json!({"session": ran}));
    the_pane_is_a_shell_and_the_command_ran_once(&server, &ran, &recorder);
    link.close();
    server.stop();
}

#[test]
fn a_configured_shell_keeps_its_arguments_after_a_server_restart() {
    let recorder = Recorder::new();
    let home = configured(&json!({"default_shell": command_line(&recorder)}));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let shown = session(&link, first);
    recorder.until_runs(1);
    server.live(&shown);
    link.close();
    server.stop();
    let server = Server::start(home.path(), &["--restore"], &[]);
    assert_eq!(recorder.until_runs(2), [whole_run(), whole_run()]);
    server.stop();
}

fn command_line(recorder: &Recorder) -> String {
    format!(
        "\"{}\" \"two words\" \"\" \"it's\" \"--flag=a b\"",
        recorder.program().display()
    )
}

#[test]
fn a_pane_of_the_default_shell_follows_the_setting_and_a_named_one_keeps_its_own() {
    let (after, named) = (Recorder::new(), Recorder::new());
    let before = if cfg!(windows) {
        "cmd.exe /D /K x"
    } else {
        "/bin/sh -s x"
    };
    let home = configured(&json!({
        "default_shell": before,
        "shells": {"mine": {"name": "Mine", "command": command_line(&named)}},
    }));
    let server = Server::start(home.path(), &[], &[]);
    let link = server.link();
    let (_, first) = workspace(&link, home.path());
    let made = call(
        &link,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": first, "direction": "vertical",
            "options": {"shell": "mine"}}),
    );
    let second = session(&link, made["surface_id"].as_u64().unwrap());
    assert_eq!(named.until_runs(1), [whole_run()]);
    server.live(&second);
    let shown = server.live(&session(&link, first));
    assert_eq!(shown.manifest.launch.args.last().unwrap(), "x");
    link.close();
    server.stop();
    sets(home.path(), &json!({"default_shell": command_line(&after)}));
    let server = Server::start(home.path(), &["--restore"], &[]);
    assert_eq!(named.until_runs(2), [whole_run(), whole_run()]);
    assert_eq!(after.until_runs(1), [whole_run()]);
    server.stop();
}

fn built(stem: &str) -> PathBuf {
    let name = format!("{stem}{}", std::env::consts::EXE_SUFFIX);
    let built = Path::new(env!("CARGO_BIN_EXE_paneflow-server")).with_file_name(name);
    assert!(built.is_file(), "{} is missing", built.display());
    built
}

#[test]
fn an_agent_run_as_the_command_of_a_pane_is_resumed_in_the_shell_that_takes_its_place() {
    const AGENT: &str = "agent-of-the-user";
    let resumed = ["argv-dump", "two words"];
    let (tools, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let agent = tools
        .path()
        .join(format!("{AGENT}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_paneflow-session-fixture"), &agent).unwrap();
    let mut command = vec![AGENT];
    command.extend(resumed);
    let home = configured(&json!({
        "default_shell": if cfg!(windows) { "cmd.exe" } else { "/bin/bash" },
        "shell_integration": true,
        "terminal": {"program_resume": {"accept_elevated": true,
            "rules": {"again": {"command": command}}}},
    }));
    let helpers = home
        .path()
        .join("cache/bin")
        .join(paneflow_host::helpers::HELPER_VERSION);
    std::fs::create_dir_all(&helpers).unwrap();
    for stem in ["paneflow-resume", "paneflow-ai-hook"] {
        let helper = built(stem);
        std::fs::copy(&helper, helpers.join(helper.file_name().unwrap())).unwrap();
    }
    let known = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(tools.path().to_path_buf()).chain(std::env::split_paths(&known)),
    )
    .unwrap();
    let env = [("PATH", path.into_string().unwrap())];
    let server = Server::start(home.path(), &[], &env);
    let link = server.link();
    let (_, first) = workspace(&link, work.path());
    let report = format!("report:{}", command.join(","));
    let made = call(
        &link,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": first, "direction": "vertical",
            "options": {"shell": "none", "cwd": work.path(),
                "command": [agent, "resume-report", report, "await"]}}),
    );
    let ran = session(&link, made["surface_id"].as_u64().unwrap());
    let reported = until("the agent reports", || {
        Some(server.row(&ran)).filter(|row| !row.manifest.program_resume.records().is_empty())
    });
    assert!(reported.manifest.program_resume.records()[0].first_process);
    until("the report is saved", || {
        let saved = std::fs::read(manifest_of(home.path(), &ran)).ok()?;
        let saved: Value = serde_json::from_slice(&saved).ok()?;
        saved["program_resume"]["records"]
            .as_array()
            .filter(|records| !records.is_empty())
            .map(Vec::len)
    });
    link.close();
    server.kill();
    let server = Server::start(home.path(), &["--restore"], &env);
    let deadline = Instant::now() + PATIENCE;
    let dump = work.path().join("argv.dump");
    while !dump.is_file() {
        let row = server.row(&ran);
        let still_resuming = !(row.live && row.resume_attempt.is_none());
        assert!(
            dump.is_file() || (still_resuming && Instant::now() < deadline),
            "{row:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let received = String::from_utf8(std::fs::read(dump).unwrap()).unwrap();
    let received: Vec<&str> = received.split_terminator('\0').skip(1).collect();
    assert_eq!(received, resumed);
    let opened = server.row(&ran).manifest.launch.shell;
    let wanted = if cfg!(windows) { "cmd.exe" } else { "bash" };
    assert_eq!(
        Path::new(&opened).file_name(),
        Some(std::ffi::OsStr::new(wanted))
    );
    server.stop();
}
