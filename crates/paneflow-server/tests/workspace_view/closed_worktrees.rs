use super::set_aside::spoil;
use super::undo::{idle, live_pid, undo, wait_for_end};
use super::*;
use crate::remote_surfaces::{Machine, line_that_reports};
use paneflow_api::methods::config::WORKTREE_REPLY_DEADLINE;

fn git(repo: &Path, args: &[&str]) -> String {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(done.status.success(), "{args:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

struct Bench {
    server: Server,
    home: tempfile::TempDir,
    root: tempfile::TempDir,
    link: Link,
    stays: u64,
    feature: u64,
    session: String,
    path: PathBuf,
}

impl Bench {
    fn start() -> Self {
        let home = configured_home();
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "init\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let config = home.path().join("paneflow.json");
        let mut settings: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        settings["worktrees"] = json!({"dir": root.path().join("worktrees")});
        std::fs::write(&config, settings.to_string()).unwrap();
        let server = start_server(home.path());
        let (link, _events) = open_link(&server, "app");
        let stays = create_workspace(&link, "stays", Some(idle()));
        link.call(
            "workspace.up",
            json!({"name": "feature", "panes": [
                {"cwd": repo, "worktree": {"branch": "feat/undo"}, "command": idle()}
            ]}),
            WORKTREE_REPLY_DEADLINE,
        )
        .unwrap();
        let listed = call(&link, "workspace.list", json!({}));
        let feature = listed["workspaces"][1]["workspace_id"].as_u64().unwrap();
        let session = bound_session(&link, feature);
        let mut bench = Self {
            home,
            root,
            server,
            link,
            stays,
            feature,
            session,
            path: PathBuf::new(),
        };
        let (owner, path) = bench.recorded().expect("the worktree is recorded");
        assert_eq!(owner, "feature");
        bench.path = path;
        bench.program_runs();
        bench
    }

    fn program_runs(&self) {
        let read = json!({"session": self.session, "lines": 100});
        let deadline = Instant::now() + PATIENCE;
        loop {
            let shown = self.link.call("surface.read", read.clone(), PATIENCE);
            if shown.as_ref().is_ok_and(|read| {
                read["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("fixture idle"))
            }) {
                return;
            }
            assert!(Instant::now() < deadline, "{shown:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn recorded(&self) -> Option<(String, PathBuf)> {
        recorded_by(&self.link)
    }

    fn close(&self, link: &Link, workspace: u64, seconds: u64) {
        call(
            link,
            "layout.apply",
            json!({"ops": [{"op": "close_workspace", "workspace": workspace, "focus": true,
                "undoable_for_secs": seconds}]}),
        );
    }

    fn stays_on_disk(&self) {
        std::thread::sleep(Duration::from_millis(1_500));
        assert!(self.path.join("README.md").is_file(), "the folder is kept");
    }

    fn is_removed(&self) {
        let deadline = Instant::now() + WORKTREE_REPLY_DEADLINE;
        while self.path.exists() {
            assert!(Instant::now() < deadline, "the folder is never removed");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn is_listed_by(&self, workspace: &str) {
        let deadline = Instant::now() + PATIENCE;
        while self.recorded() != Some((workspace.to_string(), self.path.clone())) {
            assert!(Instant::now() < deadline, "{:?}", self.recorded());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn repo(&self) -> PathBuf {
        self.root.path().join("repo")
    }

    fn snapshots(&self) -> Vec<String> {
        let listed = git(
            &self.repo(),
            &["for-each-ref", "--format=%(refname)", "refs/paneflow"],
        );
        listed.lines().map(str::to_string).collect()
    }

    fn move_the_folder_to(&self, aside: &Path) {
        let deadline = Instant::now() + PATIENCE;
        while let Err(error) = std::fs::rename(&self.path, aside) {
            assert!(Instant::now() < deadline, "{error}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn pane_inside(&self, workspace: u64) -> (u64, String) {
        let made = call(
            &self.link,
            "surface.create",
            json!({"variant": "terminal", "workspace_id": workspace, "detached": true,
                "options": {"command": idle(), "cwd": self.path}}),
        );
        let session = made["session"].as_str().unwrap().to_string();
        let deadline = Instant::now() + PATIENCE;
        while live_pid(&self.link, &session).is_none() {
            assert!(Instant::now() < deadline, "the program starts");
            std::thread::sleep(Duration::from_millis(50));
        }
        (made["surface_id"].as_u64().unwrap(), session)
    }
}

fn recorded_by(link: &Link) -> Option<(String, PathBuf)> {
    let layout = call(link, "layout.view", json!({}));
    layout["view"]["state"]["workspaces"]
        .as_array()?
        .iter()
        .find_map(|ws| {
            let path = ws["extras"]["managed_worktrees"][0]["path"].as_str()?;
            Some((ws["title"].as_str()?.to_string(), PathBuf::from(path)))
        })
}

#[test]
fn a_window_that_closes_undoes_and_closes_again_keeps_the_worktree_until_the_last_close_ends() {
    let bench = Bench::start();
    std::fs::write(bench.path.join("draft.txt"), "unsaved\n").unwrap();
    for _ in 0..2 {
        bench.close(&bench.link, bench.feature, 60);
        assert_eq!(bench.recorded(), None);
        bench.stays_on_disk();
        undo(&bench.link);
        assert_eq!(bench.recorded().unwrap().1, bench.path);
    }
    assert!(live_pid(&bench.link, &bench.session).is_some());
    bench.close(&bench.link, bench.feature, 3);
    bench.stays_on_disk();
    bench.is_removed();
    assert_eq!(live_pid(&bench.link, &bench.session), None);
    assert_eq!(bench.snapshots().len(), 1, "the draft is saved");
}

#[test]
fn a_closed_worktree_on_a_branch_without_a_commit_is_removed() {
    let bench = Bench::start();
    git(&bench.path, &["switch", "-q", "--orphan", "empty"]);
    bench.close(&bench.link, bench.feature, 0);
    bench.is_removed();
    assert_eq!(bench.recorded(), None);
    assert_eq!(bench.snapshots(), Vec::<String>::new());
}

#[test]
fn a_window_that_leaves_before_its_time_ends_leaves_no_worktree_behind() {
    let bench = Bench::start();
    let (window, _events) = open_link(&bench.server, "app");
    bench.close(&window, bench.feature, 600);
    bench.stays_on_disk();
    window.close();
    bench.is_removed();
}

#[test]
fn a_program_of_another_workspace_keeps_the_worktree_until_it_is_no_longer_needed() {
    let bench = Bench::start();
    create_workspace(&bench.link, "last", Some(idle()));
    let (_, session) = bench.pane_inside(bench.stays);
    bench.close(&bench.link, bench.feature, 0);
    bench.is_listed_by("stays");
    assert!(live_pid(&bench.link, &session).is_some());
    bench.close(&bench.link, bench.stays, 60);
    bench.stays_on_disk();
    assert!(live_pid(&bench.link, &session).is_some());
    undo(&bench.link);
    bench.close(&bench.link, bench.stays, 0);
    wait_for_end(&bench.link, &session);
    bench.is_removed();
}

#[test]
fn a_program_of_another_server_in_a_folder_of_the_same_name_keeps_no_worktree() {
    let bench = Bench::start();
    let far = Machine::listening();
    let elsewhere = tempfile::tempdir().unwrap();
    let moves = line_that_reports(elsewhere.path(), &bench.path);
    let address = format!("ws://{}", far.address());
    let known = call(
        &bench.link,
        "hosts.put",
        json!({"host": {"label": "lab", "endpoints": [address]}}),
    );
    let made = call(
        &bench.link,
        "surface.create",
        json!({"variant": "terminal.shell", "host": known["host"]["id"],
            "workspace_id": bench.stays, "detached": true,
            "options": {"cwd": elsewhere.path()}}),
    );
    call(
        &bench.link,
        "terminal.input",
        json!({"session": made["session"], "parts": [{"text": format!("{moves}\r")}]}),
    );
    let deadline = Instant::now() + PATIENCE;
    loop {
        let listed = call(&bench.link, "session.list", json!({}));
        let rows = listed["sessions"].as_array().unwrap();
        if rows
            .iter()
            .any(|row| row["session"] == made["session"] && row["cwd"] == json!(bench.path))
        {
            break;
        }
        assert!(Instant::now() < deadline, "{listed}");
        std::thread::sleep(Duration::from_millis(50));
    }
    bench.close(&bench.link, bench.feature, 0);
    let deadline = Instant::now() + WORKTREE_REPLY_DEADLINE;
    while bench.path.exists() {
        assert_eq!(bench.recorded(), None, "no other workspace takes it");
        assert!(Instant::now() < deadline, "the folder is never removed");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(bench.recorded(), None);
}

#[test]
fn a_program_closed_for_a_time_in_another_workspace_keeps_the_worktree_and_no_heir_takes_it() {
    let bench = Bench::start();
    let (surface, session) = bench.pane_inside(bench.stays);
    call(
        &bench.link,
        "surface.close",
        json!({"surface_id": surface, "undoable_for_secs": 5}),
    );
    bench.close(&bench.link, bench.feature, 0);
    bench.stays_on_disk();
    assert!(live_pid(&bench.link, &session).is_some());
    assert_eq!(bench.recorded(), None);
    bench.is_removed();
    assert_eq!(bench.recorded(), None);
}

#[test]
fn a_server_that_stops_before_the_time_ends_removes_the_worktree_when_it_starts_again() {
    for crashes in [false, true] {
        let mut bench = Bench::start();
        bench.close(&bench.link, bench.feature, 600);
        bench.stays_on_disk();
        if crashes {
            bench.server.kill();
        } else {
            bench.link.close();
            bench.server.stop();
        }
        if crashes {
            assert!(bench.path.exists());
        }
        let _server = restart_server(bench.home.path());
        bench.is_removed();
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
enum UsedBy {
    ProgramInIt,
    ProgramInOneOfItsFolders,
    FileOpenForOthersToDelete,
    OneOfItsProgramsRunning,
}

#[cfg(windows)]
enum Using {
    Program(std::process::Child),
    File(#[expect(dead_code, reason = "held open")] std::fs::File),
}

#[cfg(windows)]
impl Using {
    fn start(how: UsedBy, worktree: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt as _;
        const SHARED_FOR_DELETION_ONLY: u32 = 4;
        let inside = worktree.join("inside");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(worktree.join(".gitignore"), "inside/\n").unwrap();
        let (program, folder) = match how {
            UsedBy::FileOpenForOthersToDelete => {
                let file = inside.join("open");
                std::fs::write(&file, "x\n").unwrap();
                let mut opening = std::fs::OpenOptions::new();
                opening.read(true).share_mode(SHARED_FOR_DELETION_ONLY);
                return Self::File(opening.open(file).unwrap());
            }
            UsedBy::ProgramInIt => (PathBuf::from(fixture()), worktree.to_path_buf()),
            UsedBy::ProgramInOneOfItsFolders => (PathBuf::from(fixture()), inside),
            UsedBy::OneOfItsProgramsRunning => {
                let program = inside.join("built.exe");
                std::fs::copy(fixture(), &program).unwrap();
                (program, std::env::temp_dir())
            }
        };
        let started = Command::new(program)
            .arg("idle")
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
        Self::Program(started.unwrap())
    }
}

#[cfg(windows)]
impl Drop for Using {
    fn drop(&mut self) {
        if let Self::Program(program) = self {
            let _ = program.kill();
            let _ = program.wait();
        }
    }
}

#[cfg(windows)]
#[test]
fn a_closed_worktree_in_use_is_saved_once_and_removed_once_nothing_uses_it() {
    for how in [
        UsedBy::ProgramInIt,
        UsedBy::ProgramInOneOfItsFolders,
        UsedBy::FileOpenForOthersToDelete,
        UsedBy::OneOfItsProgramsRunning,
    ] {
        let mut bench = Bench::start();
        std::fs::write(bench.path.join("draft.txt"), "unsaved\n").unwrap();
        let using = Using::start(how, &bench.path);
        bench.close(&bench.link, bench.feature, 0);
        let deadline = Instant::now() + WORKTREE_REPLY_DEADLINE;
        while bench.snapshots().is_empty() {
            assert!(Instant::now() < deadline, "{how:?}: no removal starts");
            std::thread::sleep(Duration::from_millis(50));
        }
        for restarts in [false, true] {
            if restarts {
                bench.server.kill();
                bench.server = restart_server(bench.home.path());
                bench.link = open_link(&bench.server, "app").0;
            }
            std::thread::sleep(Duration::from_secs(8));
            assert_eq!(bench.recorded(), None, "{how:?}, restarts: {restarts}");
            assert_eq!(bench.snapshots().len(), 1, "{how:?}, restarts: {restarts}");
            assert!(bench.path.is_dir(), "{how:?}, restarts: {restarts}");
        }
        drop(using);
        bench.is_removed();
        let snapshots = bench.snapshots();
        assert_eq!(snapshots.len(), 1, "{how:?}");
        let draft = format!("{}:draft.txt", snapshots[0]);
        assert_eq!(git(&bench.repo(), &["show", &draft]), "unsaved\n");
    }
}

#[test]
fn a_closed_worktree_whose_removal_is_refused_for_a_moment_is_removed_afterwards() {
    let bench = Bench::start();
    std::fs::write(bench.path.join("draft.txt"), "unsaved\n").unwrap();
    let path = bench.path.to_str().unwrap();
    git(&bench.repo(), &["worktree", "lock", path]);
    bench.close(&bench.link, bench.feature, 0);
    let deadline = Instant::now() + WORKTREE_REPLY_DEADLINE;
    while bench.snapshots().is_empty() {
        assert!(Instant::now() < deadline, "no removal starts");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    git(&bench.repo(), &["worktree", "unlock", path]);
    let deadline = Instant::now() + PATIENCE;
    while bench.path.exists() {
        assert_eq!(bench.recorded(), None);
        assert!(Instant::now() < deadline, "the folder is never removed");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(bench.snapshots().len(), 1);
}

#[test]
fn a_worktree_listed_again_after_refused_removals_forgets_what_they_saved() {
    let bench = Bench::start();
    std::fs::write(bench.path.join("draft.txt"), "unsaved\n").unwrap();
    let path = bench.path.to_str().unwrap();
    git(&bench.repo(), &["worktree", "lock", path]);
    bench.close(&bench.link, bench.feature, 0);
    let deadline = Instant::now() + WORKTREE_REPLY_DEADLINE;
    while bench.recorded().is_none() {
        assert!(Instant::now() < deadline, "no workspace lists it");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(bench.snapshots().len(), 1);

    std::fs::remove_file(bench.path.join("draft.txt")).unwrap();
    std::fs::write(bench.path.join("later.txt"), "later\n").unwrap();
    git(&bench.repo(), &["worktree", "unlock", path]);
    create_workspace(&bench.link, "last", Some(idle()));
    bench.close(&bench.link, bench.stays, 0);
    bench.is_removed();

    let snapshots = bench.snapshots();
    assert_eq!(snapshots.len(), 2);
    let saved: Vec<String> = snapshots
        .iter()
        .map(|snapshot| git(&bench.repo(), &["ls-tree", "--name-only", snapshot]))
        .collect();
    let after = saved.iter().find(|files| files.contains("later.txt"));
    let after = after.expect("the later work is saved");
    assert!(!after.contains("draft.txt"), "{saved:?}");
}

fn ignore_a_secret_in(folder: &Path) {
    std::fs::write(folder.join(".gitignore"), "secret.env\n").unwrap();
    std::fs::write(folder.join("secret.env"), "k=1\n").unwrap();
}

#[test]
fn a_workspace_that_goes_without_being_closed_by_name_keeps_its_worktree_and_lists_it() {
    let close_last_surface = |bench: &Bench| {
        let surface = first_surface(&view(&bench.link, bench.feature));
        json!([{"op": "close_surface", "surface": surface}])
    };
    let close_last_tab = |bench: &Bench| {
        let tab = view(&bench.link, bench.feature)["tabs"][0]["tab_id"].clone();
        json!([{"op": "close_tab", "tab": tab, "undoable_for_secs": 1}])
    };
    let end_the_program = |bench: &Bench| {
        call(
            &bench.link,
            "session.stop",
            json!({"session": bench.session}),
        );
        json!([])
    };
    let ways: [&dyn Fn(&Bench) -> Value; 3] =
        [&close_last_surface, &close_last_tab, &end_the_program];
    for way in ways {
        let bench = Bench::start();
        ignore_a_secret_in(&bench.path);
        let ops = way(&bench);
        if ops != json!([]) {
            call(&bench.link, "layout.apply", json!({"ops": ops}));
            bench.is_listed_by("stays");
        }
        bench.stays_on_disk();
        assert!(bench.path.join("secret.env").is_file());
        assert!(bench.recorded().is_some());
    }
}

#[test]
fn a_kept_worktree_stays_and_is_listed_when_the_server_stops_before_the_time_ends() {
    let mut bench = Bench::start();
    let tab = view(&bench.link, bench.feature)["tabs"][0]["tab_id"].clone();
    call(
        &bench.link,
        "layout.apply",
        json!({"ops": [{"op": "close_tab", "tab": tab, "undoable_for_secs": 600}]}),
    );
    bench.stays_on_disk();
    assert_eq!(bench.recorded(), None);
    bench.server.kill();
    bench.server = restart_server(bench.home.path());
    bench.link = open_link(&bench.server, "app").0;
    bench.is_listed_by("stays");
    bench.stays_on_disk();
}

#[test]
fn a_worktree_that_a_layout_set_aside_may_still_use_is_kept_and_listed() {
    for whole_file in [true, false] {
        let mut bench = Bench::start();
        ignore_a_secret_in(&bench.path);
        let lost = bound_session(&bench.link, bench.stays);
        bench.close(&bench.link, bench.feature, 600);
        bench.server.stop();
        bench.link.close();
        spoil(bench.home.path(), &lost, whole_file);

        for start in ["first", "second"] {
            bench.server = restart_server(bench.home.path());
            bench.link = open_link(&bench.server, "app").0;
            create_workspace(&bench.link, start, None);
            bench.stays_on_disk();
            assert!(bench.path.join("secret.env").is_file(), "{start}");
            if start == "first" {
                bench.link.close();
                bench.server.stop();
            }
        }
        let deadline = Instant::now() + PATIENCE;
        while bench.recorded().is_none() {
            assert!(Instant::now() < deadline, "no workspace lists it");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn link_to(target: &Path, at: &Path) {
    #[cfg(windows)]
    {
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([at, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[test]
fn a_link_that_took_the_place_of_the_worktree_is_not_followed() {
    let bench = Bench::start();
    let other = bench.root.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("keep.txt"), "x").unwrap();
    std::fs::copy(bench.path.join(".git"), other.join(".git")).unwrap();
    let aside = bench.root.path().join("aside");
    let (window, _events) = open_link(&bench.server, "app");
    bench.close(&window, bench.feature, 600);
    if std::fs::rename(&bench.path, &aside).is_err() {
        if !cfg!(windows) {
            panic!("only Windows refuses to move a folder in use");
        }
        return;
    }
    link_to(&other, &bench.path);
    window.close();
    bench.is_listed_by("stays");
    assert!(other.join("keep.txt").is_file());
    assert!(other.join(".git").is_file());
    assert!(aside.join("README.md").is_file());
}

#[test]
fn a_folder_that_took_the_place_of_the_worktree_while_the_server_was_down_is_kept() {
    for is_a_link in [true, false] {
        let mut bench = Bench::start();
        bench.close(&bench.link, bench.feature, 600);
        bench.stays_on_disk();
        bench.server.stop();
        bench.link.close();
        let aside = bench.root.path().join("aside");
        bench.move_the_folder_to(&aside);
        let kept = if is_a_link {
            link_to(&aside, &bench.path);
            aside.join("README.md")
        } else {
            std::fs::create_dir(&bench.path).unwrap();
            for file in [".git", "README.md"] {
                std::fs::copy(aside.join(file), bench.path.join(file)).unwrap();
            }
            ignore_a_secret_in(&bench.path);
            bench.path.join("secret.env")
        };
        bench.server = restart_server(bench.home.path());
        bench.link = open_link(&bench.server, "app").0;
        bench.is_listed_by("stays");
        assert!(kept.is_file(), "{is_a_link}");
    }
}

#[test]
fn a_server_killed_between_the_snapshot_and_the_deletion_loses_nothing_and_ends_the_removal() {
    let mut bench = Bench::start();
    std::fs::write(bench.path.join("draft.txt"), "unsaved\n").unwrap();
    let held = bench.path.join("held");
    std::fs::create_dir(&held).unwrap();
    std::fs::write(held.join("file"), "x\n").unwrap();
    let blocked = Blocked::from_deletion(&bench.path, &held);
    bench.close(&bench.link, bench.feature, 0);
    let deadline = Instant::now() + WORKTREE_REPLY_DEADLINE;
    while bench.snapshots().is_empty() {
        assert!(Instant::now() < deadline, "no snapshot is taken");
        std::thread::sleep(Duration::from_millis(5));
    }
    bench.server.kill();
    let first = bench.snapshots().remove(0);
    assert!(held.join("file").is_file());
    assert!(bench.path.join(".git").is_file());
    drop(blocked);
    bench.server = restart_server(bench.home.path());
    bench.is_removed();
    assert_eq!(
        git(&bench.repo(), &["show", &format!("{first}:draft.txt")]),
        "unsaved\n"
    );
    assert!(bench.repo().join("README.md").is_file());
}

#[cfg(windows)]
struct Blocked(#[expect(dead_code, reason = "held open")] std::fs::File);

#[cfg(windows)]
impl Blocked {
    fn from_deletion(_worktree: &Path, folder: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt as _;
        let mut options = std::fs::OpenOptions::new();
        let file = options.read(true).share_mode(3).open(folder.join("file"));
        Self(file.unwrap())
    }
}

#[cfg(unix)]
struct Blocked(PathBuf);

#[cfg(unix)]
impl Blocked {
    fn from_deletion(worktree: &Path, _folder: &Path) -> Self {
        let folder = worktree.parent().unwrap();
        set_mode(folder, 0o500);
        Self(folder.to_path_buf())
    }
}

#[cfg(unix)]
impl Drop for Blocked {
    fn drop(&mut self) {
        set_mode(&self.0, 0o700);
    }
}

#[cfg(unix)]
fn set_mode(folder: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
}
