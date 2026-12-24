use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES,
};

use super::*;
use crate::status::{StatusOptions, StatusScope, UntrackedFiles};

#[path = "users_settings_tests.rs"]
mod users_settings;

struct WatchedShare {
    name: String,
    visits: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    watcher: Option<std::thread::JoinHandle<()>>,
    _turn: Option<std::fs::File>,
}

const FIRST_FILE_OF_A_GIT_DIRECTORY: &str = "HEAD";

fn listen(local: &str) -> OwnedHandle {
    let local = std::ffi::OsStr::new(local);
    let local: Vec<u16> = local.encode_wide().chain(Some(0)).collect();
    let pipe = unsafe {
        CreateNamedPipeW(
            local.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_NOWAIT,
            PIPE_UNLIMITED_INSTANCES,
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

impl WatchedShare {
    fn open() -> Self {
        Self::watching(&[], None)
    }

    fn open_with_the_first_file_of_a_git_directory() -> Self {
        let turn = std::env::temp_dir().join("paneflow-share-head.lock");
        let turn = std::fs::File::create(turn).unwrap();
        turn.lock().unwrap();
        Self::watching(&[FIRST_FILE_OF_A_GIT_DIRECTORY], Some(turn))
    }

    fn watching(shared_names: &[&str], turn: Option<std::fs::File>) -> Self {
        static OPENED: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "paneflow-share-{}-{}",
            std::process::id(),
            OPENED.fetch_add(1, Ordering::Relaxed)
        );
        let pipes: Vec<_> = std::iter::once(name.as_str())
            .chain(shared_names.iter().copied())
            .map(|entry| listen(&format!(r"\\.\pipe\{entry}")))
            .collect();
        let visits = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let (seen, ended) = (Arc::clone(&visits), Arc::clone(&closed));
        let watcher = std::thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                for pipe in &pipes {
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
            _turn: turn,
        }
    }

    fn path(&self) -> String {
        format!("//127.0.0.1/pipe/{}", self.name)
    }

    fn visits_during(&self, run: impl FnOnce()) -> usize {
        std::thread::sleep(Duration::from_millis(50));
        let before = self.visits.load(Ordering::Relaxed);
        run();
        std::thread::sleep(Duration::from_millis(50));
        self.visits.load(Ordering::Relaxed) - before
    }

    fn this_computer_serves_it(&self) -> bool {
        self.visits_during(|| {
            let _ = std::fs::File::open(self.path());
        }) > 0
    }
}

impl Drop for WatchedShare {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

fn write(folder: &Path, name: &str, content: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, content).unwrap();
}

fn link_to(share: &str, at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(at);
    std::os::windows::fs::symlink_file(share.replace('/', r"\"), at)
        .unwrap_or_else(|error| panic!("turn on Developer Mode to make links: {error}"));
}

fn object_file(repo: &Path, name: &str) -> PathBuf {
    let object = fixture::run(repo, &["rev-parse", name]);
    let (folder, file) = object.trim().split_at(2);
    repo.join(".git/objects").join(folder).join(file)
}

fn status(repo: &Path) {
    let options = StatusOptions {
        untracked: UntrackedFiles::All,
        ignore_submodules: None,
        scope: StatusScope::Repository,
        output_cap: 1024 * 1024,
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let _ = crate::status::status(repo, &options, deadline);
}

fn plant_a_submodule(repo: &Path) {
    let head = fixture::run(repo, &["rev-parse", "HEAD"]);
    let link = format!("160000,{},x", head.trim());
    fixture::run(repo, &["update-index", "--add", "--cacheinfo", &link]);
}

type Trap = (&'static str, fn(repo: &Path, share: &str), fn(repo: &Path));

const TRAPS: [Trap; 11] = [
    (
        "the pointer of a submodule",
        |repo, share| {
            let parent = share.rsplit_once('/').unwrap().0;
            write(repo, "x/.git", &format!("gitdir: {parent}\n"));
            plant_a_submodule(repo);
        },
        status,
    ),
    (
        "the shared folder of a nested repository",
        |repo, share| {
            fixture::init(&repo.join("x"));
            write(repo, "x/.git/commondir", &format!("{share}\n"));
        },
        status,
    ),
    (
        "a link deep in the references",
        |repo, share| link_to(share, &repo.join(".git/refs/heads/a/b")),
        |repo| {
            let _ = worktree::list_branches(repo);
        },
    ),
    (
        "a link deep in the logs",
        |repo, share| link_to(share, &repo.join(".git/logs/refs/heads/new")),
        |repo| {
            let _ = worktree::create_branch_checkout(repo, "new", None);
        },
    ),
    (
        "a link deep in the objects",
        |repo, share| link_to(share, &object_file(repo, "HEAD^{tree}")),
        status,
    ),
    (
        "a link among the packs",
        |repo, share| {
            write(repo, ".git/objects/pack/pack-a.idx", "");
            link_to(share, &repo.join(".git/objects/pack/pack-a.pack"));
        },
        status,
    ),
    (
        "a file its settings include",
        |repo, share| {
            let config = std::fs::read_to_string(repo.join(".git/config")).unwrap();
            let config = format!("{config}[include]\n\tpath = {share}\n");
            write(repo, ".git/config", &config);
        },
        status,
    ),
    (
        "a file its settings include, for a program that runs Git itself",
        |repo, share| {
            let settings = format!("[include]\n\tpath = {share}\n");
            let config = repo.join(".git/config");
            let before = std::fs::read_to_string(&config).unwrap();
            std::fs::write(config, before + &settings).unwrap();
        },
        |repo| {
            let program = fixture::command(repo, &["config", "--list"]);
            let _ = paneflow_process::run_with_timeout(
                crate::command::launch_where_a_pane_may_write(program, repo).unwrap(),
                Duration::from_secs(30),
                1 << 20,
            );
        },
    ),
    (
        "a submodule whose HEAD is a link",
        |repo, share| {
            plant_a_submodule(repo);
            fixture::init(&repo.join("x"));
            link_to(share, &repo.join("x/.git/HEAD"));
        },
        status,
    ),
    (
        "a HEAD that is a link, when Paneflow reads the branch",
        |repo, share| link_to(share, &repo.join(".git/HEAD")),
        |repo| {
            let git_dir = crate::repo::find_git_dir(repo.to_str().unwrap()).unwrap();
            let _ = crate::repo::read_capped(&git_dir.join("HEAD"), 1024);
        },
    ),
    (
        "a link deep in the references, when a worktree is removed",
        |repo, share| link_to(share, &repo.join(".git/refs/heads/a/b")),
        |repo| {
            if let Ok(made) = worktree::create_branch_checkout(repo, "new", None) {
                write(&made.path, "a.txt", "changed\n");
                let _ = worktree::snapshot_and_remove(repo, &made.path);
            }
        },
    ),
];

#[test]
fn git_never_visits_a_share_named_in_a_restricted_folder() {
    let share = WatchedShare::open_with_the_first_file_of_a_git_directory();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let mut visited = Vec::new();
    for (trap, plant, act) in TRAPS {
        let visits_when = |restricted: bool| {
            let bench = Bench::new();
            let _root = scoped_root(bench.at("worktrees"));
            let repo = bench.at("repo");
            fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
            plant(&repo, &share.path());
            if restricted {
                bench.give_to_a_sandbox(&repo);
            }
            share.visits_during(|| act(&repo))
        };
        visited.push((trap, visits_when(false) > 0, visits_when(true) > 0));
    }
    let expected = TRAPS.map(|(trap, _, _)| (trap, true, false));
    assert_eq!(
        visited, expected,
        "(trap, visited, visited when restricted)"
    );
}

#[test]
fn git_never_visits_a_share_a_live_pane_names_after_every_check() {
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let bench = Bench::new();
    let repo = bench.repo("repo");
    bench.give_to_a_sandbox(&repo);
    let alternates = repo.join(".git/objects/info/alternates");
    let named = format!("{}\n", share.path());

    let _pane = PaneAtWork::on(move |moment| match moment {
        Moment::BeforeTheCheck => drop(std::fs::remove_file(&alternates)),
        Moment::BeforeGit => std::fs::write(&alternates, &named).unwrap(),
        _ => {}
    });
    let visits = share.visits_during(|| {
        let _ = worktree::resolve_base_commit(&repo, Some("0123456789abcdef"));
    });

    assert_eq!(visits, 0);
}
