use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::command::{GitProfile, git};

#[cfg(test)]
mod hidden;
#[cfg(windows)]
mod link_to_a_share;
#[cfg(windows)]
mod watched_share;
#[cfg(test)]
pub use hidden::Hidden;
#[cfg(windows)]
pub use link_to_a_share::LinkToAShare;
#[cfg(windows)]
pub use watched_share::WatchedShare;

const FIXTURE_DEADLINE: Duration = Duration::from_secs(60);

const FIXTURE_STDOUT_CAP: u64 = 16 * 1024 * 1024;

const FIXTURE_CONFIG: &[&str] = &[
    "commit.gpgsign=false",
    "tag.gpgsign=false",
    "init.defaultBranch=main",
];

const FIXTURE_IDENTITY: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "Paneflow"),
    ("GIT_AUTHOR_EMAIL", "paneflow@example.com"),
    ("GIT_COMMITTER_NAME", "Paneflow"),
    ("GIT_COMMITTER_EMAIL", "paneflow@example.com"),
];

const EMPTY_GLOBAL_CONFIG_NAME: &str = "paneflow-tests-empty-gitconfig";

pub fn link_directory(target: &Path, link: &Path) {
    let target = target.canonicalize().unwrap();
    let target = crate::repo::strip_verbatim_prefix(target);
    paneflow_home::links::link_directory(&target, link).unwrap();
}

pub fn isolate(command: &mut Command) {
    command
        .env("GIT_CONFIG_GLOBAL", empty_global_config())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_PARAMETERS");
}

pub fn command(cwd: &Path, args: &[&str]) -> Command {
    let mut fixture_args: Vec<&str> = Vec::with_capacity(FIXTURE_CONFIG.len() * 2 + args.len());
    for setting in FIXTURE_CONFIG {
        fixture_args.push("-c");
        fixture_args.push(setting);
    }
    fixture_args.extend_from_slice(args);
    let mut command = git(GitProfile::UserAction, fixture_args);
    isolate(&mut command);
    command
        .envs(FIXTURE_IDENTITY.iter().copied())
        .current_dir(cwd);
    command
}

pub fn output(cwd: &Path, args: &[&str]) -> paneflow_process::BoundedOutput {
    paneflow_process::run_with_timeout(command(cwd, args), FIXTURE_DEADLINE, FIXTURE_STDOUT_CAP)
        .unwrap_or_else(|error| panic!("git {args:?} in {} failed: {error}", cwd.display()))
}

pub fn git_succeeds(cwd: &Path, args: &[&str]) -> bool {
    output(cwd, args).status.success()
}

pub fn run(cwd: &Path, args: &[&str]) -> String {
    let out = output(cwd, args);
    assert!(
        out.status.success(),
        "git {args:?} in {} exited with {}: {}",
        cwd.display(),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn init(root: &Path) {
    std::fs::create_dir_all(root)
        .unwrap_or_else(|error| panic!("create {}: {error}", root.display()));
    run(root, &["init", "-q"]);
    let config = root.join(".git").join("config");
    let mut options = std::fs::OpenOptions::new();
    let mut file = options
        .append(true)
        .open(&config)
        .unwrap_or_else(|error| panic!("open {}: {error}", config.display()));
    std::io::Write::write_all(&mut file, b"[core]\n\tautocrlf = false\n")
        .unwrap_or_else(|error| panic!("write {}: {error}", config.display()));
}

pub fn commit_all(root: &Path, message: &str) {
    run(root, &["add", "-A"]);
    run(root, &["commit", "-q", "--no-verify", "-m", message]);
}

pub fn committed_repo(root: &Path, files: &[(&str, &str)]) {
    init(root);
    for (name, content) in files {
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .unwrap_or_else(|error| panic!("create {}: {error}", parent.display()));
        }
        std::fs::write(&path, content)
            .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
    }
    commit_all(root, "init");
}

pub fn private_temp_root() -> &'static Path {
    static ROOT: OnceLock<tempfile::TempDir> = OnceLock::new();
    ROOT.get_or_init(|| {
        tempfile::TempDir::new()
            .unwrap_or_else(|error| panic!("create the private git fixture root: {error}"))
    })
    .path()
}

fn empty_global_config() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = private_temp_root().join(EMPTY_GLOBAL_CONFIG_NAME);
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|error| panic!("create {}: {error}", path.display()));
        let metadata = file
            .metadata()
            .unwrap_or_else(|error| panic!("stat {}: {error}", path.display()));
        assert!(
            metadata.is_file() && metadata.len() == 0,
            "{} must be an empty regular file",
            path.display()
        );
        path
    })
}

pub struct HeldCheckout {
    released: Arc<AtomicBool>,
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl Drop for HeldCheckout {
    fn drop(&mut self) {
        self.released.store(true, Ordering::SeqCst);
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

pub fn hold_checkout(checkout: &Path) -> HeldCheckout {
    hold_checkout_for(checkout, FIXTURE_DEADLINE)
}

pub fn hold_checkout_for(checkout: &Path, time: Duration) -> HeldCheckout {
    let mut holder = command(checkout, &["cat-file", "--batch"]);
    holder
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = holder
        .spawn()
        .unwrap_or_else(|error| panic!("hold {}: {error}", checkout.display()));
    let released = Arc::new(AtomicBool::new(false));
    let release = Arc::clone(&released);
    let watcher = std::thread::spawn(move || {
        let deadline = Instant::now() + time;
        while !release.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(child.stdin.take());
        let _ = child.wait();
    });
    HeldCheckout {
        released,
        watcher: Some(watcher),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixture_repository_ignores_the_user_global_and_system_git_config() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("repo");
        committed_repo(&root, &[("a.txt", "a\n")]);
        let command = command(&root, &["status"]);
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&(
            "GIT_CONFIG_GLOBAL".to_string(),
            Some(empty_global_config().display().to_string())
        )));
        assert!(envs.contains(&("GIT_CONFIG_NOSYSTEM".to_string(), Some("1".to_string()))));
        for inherited in ["GIT_DIR", "GIT_INDEX_FILE"] {
            assert!(envs.contains(&(inherited.to_string(), None)), "{inherited}");
        }
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        for setting in ["commit.gpgsign=false", "tag.gpgsign=false"] {
            assert!(args.iter().any(|arg| arg == setting), "{setting}");
        }
        assert_eq!(
            run(&root, &["config", "--global", "--list"]).trim(),
            "",
            "the fixture reads an empty global config"
        );
        assert_eq!(
            run(&root, &["log", "--format=%an <%ae>"]).trim(),
            "Paneflow <paneflow@example.com>"
        );
    }

    #[test]
    fn a_signing_user_config_never_reaches_a_fixture_commit() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("repo");
        init(&root);
        run(&root, &["config", "commit.gpgsign", "true"]);
        run(&root, &["config", "tag.gpgsign", "true"]);
        run(
            &root,
            &["config", "gpg.program", "/nonexistent/paneflow-gpg"],
        );
        std::fs::write(root.join("a.txt"), "a\n").expect("file");
        commit_all(&root, "unsigned");
        run(&root, &["tag", "-a", "v1", "-m", "unsigned tag"]);
        assert!(!run(&root, &["cat-file", "commit", "HEAD"]).contains("gpgsig"));
    }

    #[test]
    #[should_panic(expected = "exited with")]
    fn a_failing_fixture_step_fails_the_test_instead_of_skipping_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        init(tmp.path());
        commit_all(tmp.path(), "nothing to commit");
    }

    #[test]
    fn the_builder_isolates_every_git_spawned_by_code_under_test() {
        let command = git(GitProfile::Probe, ["status"]);
        let global = command
            .get_envs()
            .find(|(key, _)| *key == "GIT_CONFIG_GLOBAL")
            .and_then(|(_, value)| value)
            .map(|value| value.to_os_string());
        assert_eq!(global.as_deref(), Some(empty_global_config().as_os_str()));
    }
}
