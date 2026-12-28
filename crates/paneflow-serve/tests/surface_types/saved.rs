use std::ffi::OsStr;
use std::io::{BufRead, Read as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use paneflow_home::held::Folder;
use paneflow_serve::surface_states::NotSaved;
use paneflow_serve::surface_types::Restored;

use super::*;

const HOME: &str = "PANEFLOW_TEST_LEDGER_HOME";
const CUT: &str = "PANEFLOW_TEST_LEDGER_CUT";

#[derive(Clone, Default)]
struct Ledger {
    cut: Option<usize>,
    refuses: Arc<AtomicUsize>,
    slow: Option<Duration>,
    writes_for: Duration,
    given: Arc<Mutex<Vec<Option<PathBuf>>>>,
    unsaved: Arc<Mutex<Unsaved>>,
    name: &'static str,
}

#[derive(Default)]
struct Unsaved {
    error: Option<NotSaved>,
    left: usize,
    tries: usize,
}

struct Entries {
    unsaved: Arc<Mutex<Unsaved>>,
    lines: Mutex<Vec<String>>,
    handle: SurfaceHandle,
    cut: Option<usize>,
    writes_for: Duration,
}

impl Ledger {
    fn named(name: &'static str) -> Self {
        Self {
            name,
            ..Self::default()
        }
    }

    fn starts(&self) -> Vec<Option<PathBuf>> {
        self.given.lock().unwrap().clone()
    }
}

fn read(folder: &Folder) -> std::io::Result<Vec<String>> {
    let mut count = String::new();
    folder
        .file(OsStr::new("count"))?
        .read_to_string(&mut count)?;
    let mut lines = String::new();
    folder
        .folder(OsStr::new("pages"))?
        .file(OsStr::new("lines"))?
        .read_to_string(&mut lines)?;
    let lines: Vec<String> = lines.lines().map(str::to_string).collect();
    assert_eq!(count, lines.len().to_string(), "the files of one version");
    Ok(lines)
}

impl SurfaceDriver for Ledger {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: self.name.into(),
            title: "Ledger".into(),
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: format!("{}.plain", self.name),
                ui: vec!["abacus".into()],
                ..SurfaceVariant::default()
            }],
            api: SurfaceApi {
                methods: [(
                    "write".to_string(),
                    SurfaceMethod {
                        description: "Write a line and give them all.".into(),
                        input_schema: json!({"type": "object"}),
                        output_schema: json!({}),
                        ..SurfaceMethod::default()
                    },
                )]
                .into(),
                ..SurfaceApi::default()
            },
            ..SurfaceType::default()
        }
    }

    fn deadline(&self) -> Duration {
        if self.slow.is_some() {
            Duration::from_millis(200)
        } else {
            Duration::from_secs(30)
        }
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        self.given
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(
                starting
                    .saved
                    .as_ref()
                    .map(|folder| folder.path().to_path_buf()),
            );
        if let Some(late) = self.slow {
            std::thread::sleep(late);
        }
        let refused = self
            .refuses
            .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            });
        if refused.is_ok() {
            return Err(ServeError::internal("the ledger is locked"));
        }
        let lines = match &starting.saved {
            Some(folder) => {
                read(folder).map_err(|error| ServeError::internal(error.to_string()))?
            }
            None => Vec::new(),
        };
        Ok(Arc::new(Entries {
            unsaved: Arc::clone(&self.unsaved),
            lines: Mutex::new(lines),
            handle: starting.handle,
            cut: self.cut,
            writes_for: self.writes_for,
        }))
    }
}

impl RunningSurface for Entries {
    fn call(&self, _: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(line) = args.get("line").and_then(Value::as_str) {
            lines.push(line.to_string());
            self.handle.changed();
        }
        Ok(json!(*lines))
    }

    fn save(&self, folder: &Folder) -> Result<bool, NotSaved> {
        {
            let mut unsaved = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
            unsaved.tries += 1;
            if unsaved.left > 0
                && let Some(error) = unsaved.error.clone()
            {
                unsaved.left -= 1;
                return Err(error);
            }
        }
        let lines = self
            .lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let cut = |step: usize| {
            if self.cut == Some(step) && lines.len() == 3 {
                println!("cut here");
                loop {
                    std::thread::park();
                }
            }
        };
        let write = || {
            cut(0);
            folder.new_file(OsStr::new("count"), lines.len().to_string().as_bytes())?;
            cut(1);
            folder
                .new_folder(OsStr::new("pages"))?
                .new_file(OsStr::new("lines"), lines.join("\n").as_bytes())
        };
        write()?;
        std::thread::sleep(self.writes_for);
        cut(2);
        Ok(true)
    }
}

fn open(home: &Path, types: &[&Ledger]) -> support::Server {
    let surface_types = types
        .iter()
        .map(|ledger| Arc::new((*ledger).clone()) as Arc<dyn SurfaceDriver>)
        .collect();
    let server = support::open_timed(
        home,
        Launching {
            surface_types,
            ..Launching::default()
        },
        paneflow_api::history::History::shipped(),
        paneflow_host::HostTimings {
            critical_write_deadline: WAIT,
            owner_lock_wait: WAIT,
            ..Default::default()
        },
    )
    .unwrap();
    server
        .worker()
        .restore_sessions(Restored::Everything, || ());
    server
}

pub(super) fn new_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"default_shell": shell, "shell_integration": false}).to_string(),
    )
    .unwrap();
    home
}

pub(super) fn client(home: &Path) -> Client {
    Client::connect(&paneflow_home::host_endpoint_path(home), "saved").unwrap()
}

pub(super) fn terminal(home: &Path, client: &mut Client) -> (u64, u64) {
    ok(
        client,
        "workspace.create",
        json!({"name": "w", "cwd": home}),
    );
    let view = ok(client, "layout.view", json!({}));
    let workspace = &view["view"]["state"]["workspaces"][0];
    let surface = &workspace["tabs"][0]["root"]["surface"];
    (
        workspace["id"].as_u64().unwrap(),
        surface["id"].as_u64().unwrap(),
    )
}

fn beside(client: &mut Client, terminal: u64, variant: &str) -> u64 {
    ok(
        client,
        "surface.create",
        json!({"variant": variant, "surface_id": terminal, "direction": "vertical"}),
    )["surface_id"]
        .as_u64()
        .unwrap()
}

fn lines(client: &mut Client, surface: u64, line: Option<&str>) -> Value {
    let args = line.map_or_else(|| json!({}), |line| json!({"line": line}));
    ok(
        client,
        "surface.call",
        json!({"surface_id": surface, "method": "write", "args": args}),
    )
}

fn saved_files(home: &Path) -> Vec<String> {
    fn walk(root: &Path, folder: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                walk(root, &entry.path(), found);
            } else {
                let name = entry.path().strip_prefix(root).unwrap().to_path_buf();
                found.push(name.display().to_string().replace('\\', "/"));
            }
        }
    }
    let root = paneflow_home::surface_states_dir_in(home);
    let mut found = Vec::new();
    walk(&root, &root, &mut found);
    found.sort();
    found
}

pub(super) fn files_of(home: &Path, surface: u64) -> Vec<String> {
    let of = format!("{surface}/contents/");
    saved_files(home)
        .into_iter()
        .filter(|file| file.starts_with(&of))
        .collect()
}

fn soon(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_surface_in_a_tab_or_outside_one_comes_back_with_what_it_saved() {
    let home = new_home();
    let ledger = Ledger::named("ledger");
    let server = open(home.path(), &[&ledger]);
    let mut asked = client(home.path());
    let (workspace, terminal) = terminal(home.path(), &mut asked);
    let shown = beside(&mut asked, terminal, "ledger.plain");
    let aside = ok(
        &mut asked,
        "surface.create",
        json!({"variant": "ledger.plain", "detached": true, "workspace_id": workspace}),
    )["surface_id"]
        .as_u64()
        .unwrap();
    lines(&mut asked, shown, Some("one"));
    lines(&mut asked, aside, Some("other"));
    soon("a change is saved while the server runs", || {
        !files_of(home.path(), shown).is_empty()
    });
    lines(&mut asked, shown, Some("two"));
    drop(asked);
    server.stop();

    let server = open(home.path(), &[&ledger]);
    let mut asked = client(home.path());
    assert_eq!(lines(&mut asked, shown, None), json!(["one", "two"]));
    assert_eq!(lines(&mut asked, aside, None), json!(["other"]));
    assert_eq!(files_of(home.path(), shown).len(), 2);
    ok(
        &mut asked,
        "layout.apply",
        json!({"op": {"op": "close_surface", "surface": shown}}),
    );
    drop(asked);
    server.stop();
    let server = open(home.path(), &[&ledger]);
    soon("the state of a closed surface is removed", || {
        files_of(home.path(), shown).is_empty()
    });
    assert_eq!(files_of(home.path(), aside).len(), 2);
    server.stop();
}

#[test]
fn what_a_stopping_server_cannot_save_at_first_is_saved_once_it_can() {
    for holds_a_ledger in [true, false] {
        let home = new_home();
        let ledger = Ledger::named("ledger");
        let server = open(home.path(), &[&ledger]);
        let in_the_way = paneflow_home::surface_states_dir_in(home.path());
        std::fs::write(&in_the_way, "").unwrap();
        let mut asked = client(home.path());
        let (_, terminal) = terminal(home.path(), &mut asked);
        running(&mut asked, terminal);
        let surface = holds_a_ledger.then(|| {
            let surface = beside(&mut asked, terminal, "ledger.plain");
            lines(&mut asked, surface, Some("one"));
            surface
        });
        drop(asked);
        assert!(in_the_way.is_file());
        let freed = std::thread::spawn({
            let in_the_way = in_the_way.clone();
            move || {
                std::thread::sleep(Duration::from_millis(500));
                soon("the way is free", || {
                    std::fs::remove_file(&in_the_way).is_ok()
                });
            }
        });
        server.stop();
        freed.join().unwrap();

        let of_the_terminal = format!("{terminal}/session/");
        let saved = saved_files(home.path());
        assert!(
            saved.iter().any(|file| file.starts_with(&of_the_terminal)),
            "{saved:?}"
        );
        let server = open(home.path(), &[&ledger]);
        if let Some(surface) = surface {
            let mut asked = client(home.path());
            assert_eq!(lines(&mut asked, surface, None), json!(["one"]));
        }
        server.stop();
    }
}

#[test]
fn a_stopping_server_asks_again_after_a_storage_error_and_not_after_a_refusal() {
    let full = || NotSaved::ForNow("the disk is full".into());
    let refused = || NotSaved::Refused("the ledger is closed".into());
    for (error, left, tries, kept) in [
        (full(), 3, Some(4), json!(["one", "two"])),
        (refused(), 1, Some(1), json!(["one"])),
        (full(), usize::MAX, None, json!(["one"])),
    ] {
        let home = new_home();
        let ledger = Ledger::named("ledger");
        let server = open(home.path(), &[&ledger]);
        let mut asked = client(home.path());
        let (_, terminal) = terminal(home.path(), &mut asked);
        let surface = beside(&mut asked, terminal, "ledger.plain");
        lines(&mut asked, surface, Some("one"));
        soon("the first line is saved", || {
            !files_of(home.path(), surface).is_empty()
        });
        *ledger.unsaved.lock().unwrap() = Unsaved {
            error: Some(error.clone()),
            left: usize::MAX,
            tries: 0,
        };
        lines(&mut asked, surface, Some("two"));
        soon("the second line is not saved", || {
            ledger.unsaved.lock().unwrap().tries > 0
        });
        drop(asked);
        *ledger.unsaved.lock().unwrap() = Unsaved {
            error: Some(error.clone()),
            left,
            tries: 0,
        };
        server.stop();
        let tried = ledger.unsaved.lock().unwrap().tries;
        assert!(
            tries.is_none_or(|tries| tries == tried),
            "{error:?}: {tried}"
        );
        ledger.unsaved.lock().unwrap().left = 0;
        let server = open(home.path(), &[&ledger]);
        let mut asked = client(home.path());
        assert_eq!(lines(&mut asked, surface, None), kept, "{error:?}");
        drop(asked);
        server.stop();
    }
}

#[test]
fn a_terminal_stopped_before_the_restoration_begins_is_not_started() {
    let home = new_home();
    let server = open(home.path(), &[]);
    let mut asked = client(home.path());
    let (_, first) = terminal(home.path(), &mut asked);
    running(&mut asked, first);
    drop(asked);
    server.host().request_shutdown(true).unwrap();
    server.stop();

    let server = support::open(home.path()).unwrap();
    let [ended] = &server.host().list(None)[..] else {
        panic!("one terminal comes back");
    };
    let (session, generation) = (ended.manifest.session.clone(), ended.manifest.generation);
    let mut asked = client(home.path());
    ok(&mut asked, "session.stop", json!({"session": session}));
    server
        .worker()
        .restore_sessions(Restored::Everything, || ());
    let row = server.host().inspect(&session).unwrap();
    assert!(!row.live && !row.pending_launch, "{row:?}");
    assert_eq!(row.manifest.generation, generation);
    drop(asked);
    server.stop();
}

#[test]
fn a_terminal_is_recorded_when_the_contents_use_up_the_time_of_the_stop() {
    let home = new_home();
    let ledger = Ledger {
        writes_for: Duration::from_secs(7),
        ..Ledger::named("ledger")
    };
    let server = open(home.path(), &[&ledger]);
    let in_the_way = paneflow_home::surface_states_dir_in(home.path());
    std::fs::write(&in_the_way, "").unwrap();
    let mut asked = client(home.path());
    let (_, first) = terminal(home.path(), &mut asked);
    running(&mut asked, first);
    let surface = beside(&mut asked, first, "ledger.plain");
    lines(&mut asked, surface, Some("one"));
    drop(asked);
    assert!(in_the_way.is_file());
    let freed = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        soon("the way is free", || {
            std::fs::remove_file(&in_the_way).is_ok()
        });
    });
    server.stop();
    freed.join().unwrap();
    assert_eq!(ledger.unsaved.lock().unwrap().tries, 1);
    let of_the_terminal = format!("{first}/session/");
    let saved = saved_files(home.path());
    assert!(
        saved.iter().any(|file| file.starts_with(&of_the_terminal)),
        "{saved:?}"
    );
}

#[test]
fn a_surface_whose_type_leaves_and_returns_keeps_what_it_held() {
    let home = new_home();
    let ledger = Ledger::named("ledger");
    let server = open(home.path(), &[&ledger]);
    let mut asked = client(home.path());
    let (_, terminal) = terminal(home.path(), &mut asked);
    let surface = beside(&mut asked, terminal, "ledger.plain");
    lines(&mut asked, surface, Some("one"));
    server
        .worker()
        .withdraw_surface_type("ledger", availability::crashed())
        .unwrap();
    server
        .worker()
        .register_surface_type(Arc::new(ledger.clone()))
        .unwrap();
    assert_eq!(lines(&mut asked, surface, None), json!(["one"]));
}

#[test]
fn a_slow_surface_and_a_failing_one_are_tried_twice_and_hold_nothing_else() {
    let home = new_home();
    let names = ["ledger", "slow", "locked"].map(Ledger::named);
    let [ledger, slow, locked] = &names;
    let server = open(home.path(), &[ledger, slow, locked]);
    let mut asked = client(home.path());
    let (_, terminal) = terminal(home.path(), &mut asked);
    let surfaces = names.each_ref().map(|ledger| {
        let surface = beside(&mut asked, terminal, &format!("{}.plain", ledger.name));
        lines(&mut asked, surface, Some(ledger.name));
        surface
    });
    let before = ok(&mut asked, "layout.view", json!({}))["view"]["state"].clone();
    drop(asked);
    server.stop();

    let ledger = Ledger::named("ledger");
    let slow = Ledger {
        slow: Some(Duration::from_secs(1)),
        ..Ledger::named("slow")
    };
    let locked = Ledger::named("locked");
    locked.refuses.store(usize::MAX, Ordering::Release);
    let server = open(home.path(), &[&ledger, &slow, &locked]);
    let mut asked = client(home.path());
    let after = ok(&mut asked, "layout.view", json!({}))["view"]["state"].clone();
    assert_eq!(after, before);
    assert_eq!(lines(&mut asked, surfaces[0], None), json!(["ledger"]));
    running(&mut asked, terminal);
    for (surface, tried) in [(surfaces[1], &slow), (surfaces[2], &locked)] {
        let shown = |asked: &mut Client| {
            ok(asked, "surface.describe", json!({"surface_id": surface}))["surface"]["availability"]
                .take()
        };
        soon("the surface is given up", || {
            let seen = shown(&mut asked);
            seen["reason"] == "restore_failed" && seen.get("retry_at").is_none()
        });
        let given = tried.starts();
        assert_eq!(given.len(), 2, "{given:?}");
        assert!(given[0].is_some() && given[0] == given[1], "{given:?}");
    }
    assert_eq!(lines(&mut asked, surfaces[0], None), json!(["ledger"]));
    drop(asked);
    server.stop();

    let server = open(home.path(), &names.each_ref());
    let mut asked = client(home.path());
    for (surface, ledger) in surfaces.into_iter().zip(&names) {
        assert_eq!(lines(&mut asked, surface, None), json!([ledger.name]));
    }
    server.stop();
}

#[test]
fn a_server_killed_while_a_surface_saves_reads_the_version_before() {
    if let Some(home) = std::env::var_os(HOME) {
        let ledger = Ledger {
            cut: Some(std::env::var(CUT).unwrap().parse().unwrap()),
            ..Ledger::named("ledger")
        };
        let home = PathBuf::from(home);
        let _server = open(&home, &[&ledger]);
        let mut asked = client(&home);
        let (_, terminal) = terminal(&home, &mut asked);
        let surface = beside(&mut asked, terminal, "ledger.plain");
        lines(&mut asked, surface, Some("first"));
        soon("the first version is saved", || {
            files_of(&home, surface).len() == 2
        });
        lines(&mut asked, surface, Some("kept"));
        soon(
            "the second version is named, as the first one is gone",
            || {
                let left = files_of(&home, surface);
                let second = format!("{surface}/contents/2/");
                left.len() == 2 && left.iter().all(|file| file.starts_with(&second))
            },
        );
        lines(&mut asked, surface, Some("lost"));
        println!("surface {surface}");
        loop {
            std::thread::park();
        }
    }
    for cut in 0..3 {
        let home = new_home();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                crate::child::name(a_server_killed_while_a_surface_saves_reads_the_version_before),
                "--nocapture",
            ])
            .env(HOME, home.path())
            .env(CUT, cut.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut surface = None;
        let mut reached = false;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            reached |= line.contains("cut here");
            if let Some((_, id)) = line.split_once("surface ") {
                surface = id.trim().parse::<u64>().ok().or(surface);
            }
            if reached && surface.is_some() {
                break;
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        let surface = surface.expect("the child names its surface");
        let left = files_of(home.path(), surface);
        assert_eq!(left.len(), 2 + cut, "cut {cut}: {left:?}");

        let server = open(home.path(), &[&Ledger::named("ledger")]);
        assert_eq!(files_of(home.path(), surface).len(), 2, "cut {cut}");
        let mut asked = client(home.path());
        assert_eq!(lines(&mut asked, surface, None), json!(["first", "kept"]));
        server.stop();
    }
}

fn git(repo: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(done.status.success(), "{args:?}: {done:?}");
}

#[test]
fn a_server_that_saves_while_it_stops_removes_no_closed_worktree() {
    let home = new_home();
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let config = home.path().join("paneflow.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    let worktrees = root.path().join("worktrees");
    settings["worktrees"] = json!({"dir": worktrees});
    std::fs::write(&config, settings.to_string()).unwrap();
    let ledger = Ledger {
        writes_for: Duration::from_secs(4),
        ..Ledger::named("ledger")
    };
    let server = open(home.path(), &[&ledger]);
    let mut asked = client(home.path());
    let (_, terminal) = terminal(home.path(), &mut asked);
    let surface = beside(&mut asked, terminal, "ledger.plain");
    ok(
        &mut asked,
        "workspace.up",
        json!({"name": "feature", "panes": [{"cwd": repo, "worktree": {"branch": "feat/undo"}}]}),
    );
    let view = ok(&mut asked, "layout.view", json!({}));
    let feature = &view["view"]["state"]["workspaces"][1];
    let kept = PathBuf::from(
        feature["extras"]["managed_worktrees"][0]["path"]
            .as_str()
            .unwrap_or_else(|| panic!("{feature}")),
    );
    assert!(kept.join("README.md").is_file());
    ok(
        &mut asked,
        "layout.apply",
        json!({"op": {"op": "close_workspace", "workspace": feature["id"], "focus": true, "undoable_for_secs": 600}}),
    );
    lines(&mut asked, surface, Some("one"));
    drop(asked);
    server.stop();
    assert!(kept.join("README.md").is_file());

    let server = open_once_free(home.path());
    let mut asked = client(home.path());
    assert_eq!(lines(&mut asked, surface, None), json!(["one"]));
    soon("one version is left", || {
        files_of(home.path(), surface).len() == 2
    });
    server.stop();
}

fn database(home: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(paneflow_home::state_database_path_in(home)).unwrap()
}

#[test]
fn a_read_error_on_the_saved_versions_deletes_and_replaces_no_copy() {
    let home = new_home();
    let server = open(home.path(), &[&Ledger::named("ledger")]);
    let mut asked = client(home.path());
    let (_, terminal) = terminal(home.path(), &mut asked);
    let surface = beside(&mut asked, terminal, "ledger.plain");
    lines(&mut asked, surface, Some("one"));
    drop(asked);
    server.stop();
    let kept = files_of(home.path(), surface);
    assert_eq!(kept.len(), 2);
    database(home.path())
        .execute_batch(
            "ALTER TABLE surface_states RENAME TO sound;
             CREATE TABLE surface_states (surface INTEGER, part TEXT, version INTEGER, UNIQUE (surface, part));
             INSERT INTO surface_states SELECT * FROM sound;
             INSERT INTO surface_states VALUES (999999, 'contents', NULL);",
        )
        .unwrap();

    let server = open(home.path(), &[&Ledger::named("ledger")]);
    let mut asked = client(home.path());
    lines(&mut asked, surface, Some("two"));
    let added = beside(&mut asked, terminal, "ledger.plain");
    lines(&mut asked, added, Some("new"));
    drop(asked);
    server.stop();
    assert_eq!(files_of(home.path(), surface), kept);

    database(home.path())
        .execute_batch("DELETE FROM surface_states WHERE version IS NULL;")
        .unwrap();
    let server = open(home.path(), &[&Ledger::named("ledger")]);
    let mut asked = client(home.path());
    assert_eq!(lines(&mut asked, surface, None), json!(["one"]));
    assert_eq!(lines(&mut asked, added, None), json!(["new"]));
    server.stop();
}

#[test]
fn a_surface_closed_while_it_saves_leaves_neither_a_file_nor_a_name() {
    let home = new_home();
    let slow = Ledger {
        writes_for: Duration::from_secs(3),
        ..Ledger::named("ledger")
    };
    let server = open(home.path(), &[&slow]);
    let mut asked = client(home.path());
    let (_, terminal) = terminal(home.path(), &mut asked);
    let surface = beside(&mut asked, terminal, "ledger.plain");
    lines(&mut asked, surface, Some("one"));
    soon("the save is under way", || {
        files_of(home.path(), surface).len() == 2
    });
    ok(&mut asked, "surface.close", json!({"surface_id": surface}));
    drop(asked);
    soon("its files are removed", || {
        files_of(home.path(), surface).is_empty()
    });
    server.stop();
    assert!(files_of(home.path(), surface).is_empty());
    let named: i64 = database(home.path())
        .query_row(
            "SELECT count(*) FROM surface_states WHERE surface = ?1",
            [surface.cast_signed()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(named, 0);
}

fn open_once_free(home: &Path) -> support::Server {
    soon("the server before has ended", || {
        paneflow_host::bootstrap::OwnerLock::acquire(home, Duration::ZERO).is_ok()
    });
    open(home, &[&Ledger::named("ledger")])
}

#[test]
fn a_layout_put_back_after_another_one_took_its_place_finds_every_copy() {
    type Damage = fn(&Path);
    let newer: Damage = |home| {
        database(home)
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
    };
    let unreadable: Damage = |home| {
        let path = paneflow_home::state_database_path_in(home);
        std::fs::write(path, vec![7u8; 8192]).unwrap();
    };
    let partly_read: Damage = |home| {
        database(home)
            .execute_batch(
                "INSERT INTO tabs SELECT 999999, workspace, 9, 'damaged' FROM tabs LIMIT 1;",
            )
            .unwrap();
    };
    for damage in [newer, unreadable, partly_read] {
        let home = new_home();
        let server = open_once_free(home.path());
        let mut asked = client(home.path());
        let (_, first) = terminal(home.path(), &mut asked);
        drop(asked);
        server.stop();
        let server = open_once_free(home.path());
        let mut asked = client(home.path());
        let old: Vec<u64> = (0..3)
            .map(|_| {
                let surface = beside(&mut asked, first, "ledger.plain");
                lines(&mut asked, surface, Some("old"));
                surface
            })
            .collect();
        drop(asked);
        server.stop();
        let path = paneflow_home::state_database_path_in(home.path());
        let sound = std::fs::read(&path).unwrap();
        damage(home.path());

        for round in 0..2 {
            let server = open_once_free(home.path());
            let mut asked = client(home.path());
            let before = files_of(home.path(), old[0]);
            let view = ok(&mut asked, "layout.view", json!({}));
            if !view["view"]["state"].to_string().contains("ledger") {
                let (_, first) = terminal(home.path(), &mut asked);
                let made: Vec<u64> = (0..8)
                    .map(|_| beside(&mut asked, first, "ledger.plain"))
                    .collect();
                assert!(old.iter().all(|surface| made.contains(surface)), "{made:?}");
            }
            lines(&mut asked, old[0], Some("new"));
            soon("the new copy is saved", || {
                files_of(home.path(), old[0]) != before
            });
            if round == 0 {
                lines(&mut asked, old[1], Some("new"));
                ok(&mut asked, "surface.close", json!({"surface_id": old[1]}));
            }
            std::thread::sleep(Duration::from_secs(3));
            drop(asked);
            server.stop();
        }
        std::fs::write(&path, &sound).unwrap();
        for entry in std::fs::read_dir(path.parent().unwrap()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name().to_string_lossy().starts_with("state.db.") {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }

        let server = open_once_free(home.path());
        let mut asked = client(home.path());
        for surface in old {
            assert_eq!(lines(&mut asked, surface, None), json!(["old"]));
            assert_eq!(files_of(home.path(), surface).len(), 2);
        }
        server.stop();
    }
}

#[test]
fn a_server_that_ends_its_terminals_saves_no_ended_terminal() {
    let home = new_home();
    let server = open(home.path(), &[]);
    let mut client = client(home.path());
    let (_, surface) = terminal(home.path(), &mut client);
    let copies = || {
        std::fs::read_dir(
            paneflow_home::surface_states_dir_in(home.path())
                .join(surface.to_string())
                .join("session"),
        )
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|copy| std::fs::read(copy.path().join("record.json")).ok())
        .filter_map(|record| serde_json::from_slice::<Value>(&record).ok())
        .map(|record| record["lifecycle"]["state"].clone())
        .collect::<Vec<_>>()
    };
    soon("the running terminal is saved", || copies() == ["running"]);
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let hello = paneflow_host::protocol::ClientHello::local("saved");
    paneflow_host::HostClient::connect(&endpoint, &hello)
        .unwrap()
        .shut_down(json!({"force": true}))
        .unwrap();
    let sweeps = || server.worker().work_counters()["sweeps"].as_u64().unwrap();
    let ended_at = sweeps();
    soon("the server looks again at what changed", || {
        sweeps() > ended_at + 2
    });
    drop(client);
    server.stop();
    assert_eq!(copies(), ["running"]);
}
