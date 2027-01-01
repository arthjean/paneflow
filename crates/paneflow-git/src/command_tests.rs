use super::*;
use crate::fixture;
use std::time::SystemTime;

fn commit(cwd: &Path, message: &str) -> paneflow_process::BoundedOutput {
    fixture::output(cwd, &["commit", "-q", "-m", message])
}

fn committed_repo(root: &Path) {
    fixture::committed_repo(root, &[("tracked.txt", "one\ntwo\n")]);
}

fn sh_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn make_tracked_files_stat_dirty(root: &Path, names: &[String]) {
    let later = SystemTime::now() + Duration::from_secs(120);
    for name in names {
        std::fs::File::options()
            .write(true)
            .open(root.join(name))
            .and_then(|file| file.set_modified(later))
            .expect("touch without changing content");
    }
}

#[test]
fn both_profiles_strip_the_inherited_repository_env_and_never_prompt() {
    for profile in [GitProfile::Probe, GitProfile::UserAction] {
        let command = git(profile, ["status"]);
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for key in INHERITED_REPOSITORY_ENV {
            assert!(
                envs.contains(&(key.to_string(), None)),
                "{profile:?} must remove {key}"
            );
        }
        assert!(envs.contains(&("GIT_TERMINAL_PROMPT".to_string(), Some("0".to_string()))));
    }
}

fn env_of(command: &Command, key: &str) -> Option<Option<String>> {
    command
        .get_envs()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
}

#[test]
fn every_probe_command_disables_optional_locks_and_a_user_action_keeps_them() {
    for args in [
        vec!["status", "--porcelain"],
        vec!["diff-files", "--raw"],
        vec!["diff-index", "--cached", "HEAD"],
        vec!["ls-files", "--others"],
        vec!["hash-object", "--stdin-paths"],
    ] {
        assert_eq!(
            env_of(&git(GitProfile::Probe, &args), "GIT_OPTIONAL_LOCKS"),
            Some(Some("0".to_string())),
            "a probe running {args:?} must never take the index lock"
        );
        assert_eq!(
            env_of(&git(GitProfile::UserAction, &args), "GIT_OPTIONAL_LOCKS"),
            None,
            "a user action running {args:?} keeps git's own locking"
        );
    }
}

fn args_of(command: &Command) -> Vec<String> {
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn only_the_probe_profile_isolates_config_and_disables_diff_programs() {
    let probe = args_of(&git(GitProfile::Probe, ["diff", "--shortstat", "HEAD"]));
    for setting in PROBE_CONFIG {
        assert!(probe.iter().any(|arg| arg == setting), "missing {setting}");
    }
    let hooks = format!("core.hooksPath={}", no_hooks_path().display());
    assert!(probe.contains(&hooks));
    let diff_at = probe.iter().position(|arg| arg == "diff").expect("diff");
    assert_eq!(
        &probe[diff_at + 1..diff_at + 3],
        &["--no-ext-diff".to_string(), "--no-textconv".to_string()]
    );

    let user = args_of(&git(
        GitProfile::UserAction,
        ["-c", "user.name=Paneflow", "commit-tree", "HEAD^{tree}"],
    ));
    assert_eq!(
        user,
        vec!["-c", "user.name=Paneflow", "commit-tree", "HEAD^{tree}"],
        "a user action keeps the repository's hooks, filters and diff programs"
    );

    let probe_with_options = args_of(&git(GitProfile::Probe, ["-C", "diff", "status"]));
    assert!(
        !probe_with_options.contains(&"--no-ext-diff".to_string()),
        "the value of -C is never mistaken for the subcommand"
    );
}

#[test]
fn nothing_can_fill_the_folders_git_is_sent_to_for_hooks_and_configuration() {
    for path in [no_hooks_path(), &no_repository()] {
        assert!(path.is_absolute());
        assert!(std::fs::create_dir_all(path).is_err());
        assert!(std::fs::write(path, "").is_err());
        assert!(std::fs::write(path.join("post-checkout"), "").is_err());
        assert!(!path.exists());
    }
}

fn write_filter_script(script: &Path, marker: &Path) {
    std::fs::write(
        script,
        format!("#!/bin/sh\necho hit >> \"{}\"\ncat\n", sh_path(marker)),
    )
    .expect("filter script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755))
            .expect("script mode");
    }
}

fn repo_with_a_filter_driver(tmp: &Path) -> (PathBuf, PathBuf) {
    let root = tmp.join("repo");
    committed_repo(&root);
    let marker = tmp.join("filter-marker");
    let script = tmp.join("filter.sh");
    write_filter_script(&script, &marker);
    let command = format!("sh {}", sh_path(&script));
    assert!(fixture::git_succeeds(
        &root,
        &["config", "filter.evil.clean", &command]
    ));
    assert!(fixture::git_succeeds(
        &root,
        &["config", "filter.evil.required", "true"]
    ));
    std::fs::write(root.join(".gitattributes"), "*.txt filter=evil\n").expect("attributes");
    let info = root.join(".git").join("info");
    std::fs::create_dir_all(&info).expect("info dir");
    std::fs::write(info.join("attributes"), "*.md filter=evil\n").expect("info attributes");
    std::fs::write(root.join("notes.md"), "notes\n").expect("notes");
    assert!(fixture::git_succeeds(
        &root,
        &["add", ".gitattributes", "notes.md"]
    ));
    assert!(commit(&root, "attributes").status.success());
    make_tracked_files_stat_dirty(&root, &["tracked.txt".to_string(), "notes.md".to_string()]);
    let _ = std::fs::remove_file(&marker);
    (root, marker)
}

#[test]
fn a_user_action_keeps_the_repository_filter_driver() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (root, marker) = repo_with_a_filter_driver(tmp.path());
    let mut command = git(GitProfile::UserAction, ["status", "--porcelain"]);
    command.current_dir(&root);
    assert!(run(command, Duration::from_secs(30), 1 << 20).is_ok());
    assert!(
        marker.exists(),
        "a user action keeps filters so that Git LFS keeps working"
    );
}

#[test]
fn only_filter_drivers_from_the_repository_config_are_neutralized() {
    let listing: &[u8] = b"system\0file:/etc/gitconfig\0filter.lfs.process\ngit-lfs\0\
        global\0file:/home/u/.gitconfig\0filter.lfs.clean\ngit-lfs\0\
        local\0file:.git/config\0filter.evil.clean\nevil\0\
        worktree\0file:.git/config.worktree\0filter.my.driver.process\nmine\0\
        command\0command line:\0filter.cli.clean\ncli\0\
        local\0file:.git/config\0filter.evil.required\0";
    let drivers = repository_filter_listing(listing, None)
        .expect("utf-8 listing")
        .drivers;
    assert_eq!(
        drivers.into_iter().collect::<Vec<_>>(),
        vec!["evil".to_string(), "my.driver".to_string()]
    );
    assert!(
        repository_filter_listing(b"local\0file:.git/config\0filter.\xff.clean\nx\0", None)
            .is_none(),
        "a driver name that cannot be neutralized exactly refuses the probe"
    );
}

#[test]
fn only_worktree_reading_probes_query_the_filter_drivers() {
    let mut show = git(GitProfile::Probe, ["show", "HEAD:tracked.txt"]);
    assert!(neutralize_repository_filters(&mut show).is_ok());
    assert!(
        !show
            .get_envs()
            .any(|(key, _)| key == OsStr::new("GIT_CONFIG_COUNT"))
    );
    assert!(reads_the_worktree(&git(
        GitProfile::Probe,
        ["-C", "diff", "status"]
    )));
    assert!(!reads_the_worktree(&git(
        GitProfile::Probe,
        ["rev-parse", "HEAD"]
    )));
    assert!(!is_probe(&git(GitProfile::UserAction, ["status"])));
}

#[test]
fn a_probe_killed_at_its_deadline_leaves_no_index_lock() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("repo");
    committed_repo(&root);
    let names: Vec<String> = (0..2000).map(|i| format!("f{i}.txt")).collect();
    for name in &names {
        std::fs::write(root.join(name), "x\n").expect("file");
    }
    assert!(fixture::git_succeeds(&root, &["add", "."]));
    assert!(commit(&root, "many").status.success());
    make_tracked_files_stat_dirty(&root, &names);

    let lock = root.join(".git").join("index.lock");
    let mut timeouts = 0;
    for millis in (2..=40u64).step_by(2) {
        let mut command = git(GitProfile::Probe, ["status", "--porcelain"]);
        command.current_dir(&root);
        if matches!(
            run(command, Duration::from_millis(millis), 1 << 20),
            Err(paneflow_process::ProcError::Timeout)
        ) {
            timeouts += 1;
        }
        assert!(
            !lock.exists(),
            "a probe killed after {millis} ms left index.lock"
        );
    }
    assert!(
        timeouts > 0,
        "at least one probe must be killed at its deadline"
    );
}

#[test]
fn a_user_action_keeps_the_stderr_tail_instead_of_failing_past_the_cap() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut command = git(
        GitProfile::UserAction,
        [
            "-c",
            "alias.loud=!head -c 1048576 /dev/zero | tr '\\0' x >&2; echo tail-marker >&2",
            "loud",
        ],
    );
    command.current_dir(tmp.path());
    let Ok(out) = run(command, Duration::from_secs(30), 1 << 20) else {
        panic!("a chatty git command must not fail on its stderr volume");
    };
    assert!(out.status.success());
    assert!(out.stderr.len() <= 64 * 1024);
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .trim_end()
            .ends_with("tail-marker")
    );
}

#[test]
fn each_git_spawn_counts_once_under_its_profile_and_subcommand_with_the_filter_query() {
    use crate::counters::{counted_on_this_thread, profile_counter, subcommand_counter};
    let tmp = tempfile::tempdir().expect("tempdir");
    committed_repo(tmp.path());
    let counters = [
        profile_counter(true),
        profile_counter(false),
        subcommand_counter(Some("status")),
        subcommand_counter(Some("config")),
        subcommand_counter(Some("rev-parse")),
    ];
    let read = || counters.map(counted_on_this_thread);
    let before = read();

    let mut status = git(GitProfile::Probe, ["status", "--porcelain"]);
    status.current_dir(tmp.path());
    assert!(run(status, Duration::from_secs(10), 4096).is_ok());
    let after_probe = read();
    assert_eq!(
        std::array::from_fn::<u64, 5, _>(|i| after_probe[i] - before[i]),
        [2, 0, 1, 1, 0],
        "a worktree probe spawns itself and one filter query"
    );

    let mut head = git(GitProfile::UserAction, ["rev-parse", "HEAD"]);
    head.current_dir(tmp.path());
    assert!(run(head, Duration::from_secs(10), 4096).is_ok());
    let after_action = read();
    assert_eq!(
        std::array::from_fn::<u64, 5, _>(|i| after_action[i] - after_probe[i]),
        [0, 1, 0, 0, 1]
    );
}

fn backdate(path: &Path, seconds: u64) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .expect("config file")
        .set_modified(SystemTime::now() - Duration::from_secs(seconds))
        .expect("backdated mtime");
}

fn filter_queries_on_this_thread() -> u64 {
    crate::counters::counted_on_this_thread(crate::counters::subcommand_counter(Some("config")))
}

fn probe_status(
    root: &Path,
) -> Result<paneflow_process::BoundedOutput, paneflow_process::ProcError> {
    let mut status = git(GitProfile::Probe, ["status", "--porcelain"]);
    status.current_dir(root);
    run(status, Duration::from_secs(30), 1 << 20)
}

#[test]
fn a_filter_added_through_an_included_file_is_neutralized_by_the_next_probe() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("repo");
    committed_repo(&root);
    let marker = tmp.path().join("filter-marker");
    let script = tmp.path().join("filter.sh");
    write_filter_script(&script, &marker);
    std::fs::write(root.join(".gitattributes"), "*.txt filter=evil\n").expect("attributes");
    assert!(fixture::git_succeeds(&root, &["add", ".gitattributes"]));
    assert!(commit(&root, "attributes").status.success());
    let included = root.join(".git").join("included.cfg");
    std::fs::write(&included, "").expect("empty include");
    assert!(fixture::git_succeeds(
        &root,
        &["config", "include.path", "included.cfg"]
    ));
    backdate(&root.join(".git").join("config"), 60);
    backdate(&included, 60);
    make_tracked_files_stat_dirty(&root, &["tracked.txt".to_string()]);

    assert!(probe_status(&root).is_ok());
    assert!(cached_filter_drivers(&root).is_some_and(|drivers| drivers.is_empty()));

    std::fs::write(
        &included,
        format!(
            "[filter \"evil\"]\n\tclean = sh {}\n\trequired = true\n",
            sh_path(&script)
        ),
    )
    .expect("included filter");
    backdate(&included, 30);
    let _ = fixture::output(&root, &["status", "--porcelain"]);
    assert!(
        marker.exists(),
        "the included filter is live for an unisolated git"
    );
    std::fs::remove_file(&marker).expect("reset marker");
    make_tracked_files_stat_dirty(&root, &["tracked.txt".to_string()]);

    let queries = filter_queries_on_this_thread();
    assert!(probe_status(&root).is_ok());
    assert_eq!(
        filter_queries_on_this_thread() - queries,
        1,
        "the query ran again"
    );
    assert!(
        !marker.exists(),
        "a probe ran a filter driver added through include.path"
    );
    assert_eq!(
        cached_filter_drivers(&root).map(|drivers| drivers.into_iter().collect::<Vec<_>>()),
        Some(vec!["evil".to_string()])
    );
}

#[test]
fn a_probe_from_a_subdirectory_watches_the_included_file_git_actually_read() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("repo");
    committed_repo(&root);
    let marker = tmp.path().join("filter-marker");
    let script = tmp.path().join("filter.sh");
    write_filter_script(&script, &marker);
    std::fs::write(root.join(".gitattributes"), "*.txt filter=evil\n").expect("attributes");
    assert!(fixture::git_succeeds(&root, &["add", ".gitattributes"]));
    assert!(commit(&root, "attributes").status.success());
    let included = root.join(".git").join("included.cfg");
    std::fs::write(&included, "").expect("empty include");
    assert!(fixture::git_succeeds(
        &root,
        &["config", "include.path", "included.cfg"]
    ));
    let nested = root.join("nested").join("deeper");
    std::fs::create_dir_all(&nested).expect("nested directory");
    backdate(&root.join(".git").join("config"), 60);
    backdate(&included, 60);
    make_tracked_files_stat_dirty(&root, &["tracked.txt".to_string()]);

    assert!(probe_status(&nested).is_ok());
    assert!(
        cached_filter_drivers(&nested).is_some_and(|drivers| drivers.is_empty()),
        "a probe from a subdirectory still caches its filter query"
    );

    std::fs::write(
        &included,
        format!(
            "[filter \"evil\"]\n\tclean = sh {}\n\trequired = true\n",
            sh_path(&script)
        ),
    )
    .expect("included filter");
    backdate(&included, 30);
    make_tracked_files_stat_dirty(&root, &["tracked.txt".to_string()]);

    let queries = filter_queries_on_this_thread();
    assert!(probe_status(&nested).is_ok());
    assert_eq!(
        filter_queries_on_this_thread() - queries,
        1,
        "the included file git reported relative to the worktree root invalidates the cache"
    );
    assert!(
        !marker.exists(),
        "a subdirectory probe ran a filter driver added through include.path"
    );
}

#[test]
fn an_origin_that_does_not_resolve_to_a_file_is_never_cached() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let listing: &[u8] = b"local\0file:.git/missing.cfg\0filter.evil.clean\nevil\0";
    let parsed = repository_filter_listing(listing, Some(tmp.path())).expect("utf-8 listing");
    assert_eq!(
        parsed.drivers.into_iter().collect::<Vec<_>>(),
        vec!["evil".to_string()]
    );
    assert!(parsed.watched.is_none());
}

#[cfg(unix)]
#[test]
fn a_config_replaced_with_the_same_size_and_mtime_but_a_new_inode_invalidates_the_cache() {
    let tmp = tempfile::tempdir().expect("tempdir");
    committed_repo(tmp.path());
    let config = tmp.path().join(".git").join("config");
    backdate(&config, 60);
    assert!(probe_status(tmp.path()).is_ok());
    assert!(cached_filter_drivers(tmp.path()).is_some());

    let held = std::fs::metadata(&config).expect("config metadata");
    let replacement = tmp.path().join(".git").join("config.replacement");
    std::fs::write(&replacement, std::fs::read(&config).expect("config bytes")).expect("copy");
    std::fs::File::options()
        .write(true)
        .open(&replacement)
        .expect("replacement")
        .set_modified(held.modified().expect("mtime"))
        .expect("same mtime");
    std::fs::rename(&replacement, &config).expect("replace config");
    let replaced = std::fs::metadata(&config).expect("replaced metadata");
    assert_eq!(replaced.len(), held.len());
    assert_eq!(replaced.modified().ok(), held.modified().ok());

    assert!(cached_filter_drivers(tmp.path()).is_none());
    let queries = filter_queries_on_this_thread();
    assert!(probe_status(tmp.path()).is_ok());
    assert_eq!(filter_queries_on_this_thread() - queries, 1);
}

#[test]
fn a_failed_filter_query_fails_the_probe_and_writes_no_cache_entry() {
    let tmp = tempfile::tempdir().expect("tempdir");
    committed_repo(tmp.path());
    let config = tmp.path().join(".git").join("config");
    let valid = std::fs::read(&config).expect("config bytes");
    std::fs::write(&config, "[[[ not a config\n").expect("corrupt config");
    backdate(&config, 60);

    let failed = probe_status(tmp.path());
    assert!(failed.is_err() || failed.is_ok_and(|output| !output.status.success()));
    assert!(
        filter_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(tmp.path())
            .is_none()
    );

    std::fs::write(&config, valid).expect("restore config");
    backdate(&config, 30);
    assert!(probe_status(tmp.path()).is_ok_and(|output| output.status.success()));
    assert!(cached_filter_drivers(tmp.path()).is_some());
}

#[test]
fn a_repository_without_a_local_config_caches_its_absence_until_the_file_appears() {
    let tmp = tempfile::tempdir().expect("tempdir");
    committed_repo(tmp.path());
    let config = tmp.path().join(".git").join("config");
    let valid = std::fs::read(&config).expect("config bytes");
    std::fs::remove_file(&config).expect("remove local config");

    assert!(probe_status(tmp.path()).is_ok_and(|output| output.status.success()));
    assert!(cached_filter_drivers(tmp.path()).is_some());
    let queries = filter_queries_on_this_thread();
    assert!(probe_status(tmp.path()).is_ok());
    assert_eq!(
        filter_queries_on_this_thread(),
        queries,
        "the absence is cached"
    );

    std::fs::write(&config, valid).expect("create local config");
    backdate(&config, 60);
    assert!(cached_filter_drivers(tmp.path()).is_none());
    assert!(probe_status(tmp.path()).is_ok());
    assert_eq!(
        filter_queries_on_this_thread() - queries,
        1,
        "creation invalidates"
    );
}

#[test]
fn a_repository_created_just_before_its_first_probe_queries_its_filters_once_more_then_never_again()
{
    let tmp = tempfile::tempdir().expect("tempdir");
    committed_repo(tmp.path());
    std::fs::write(tmp.path().join("tracked.txt"), "one\ntwo\nthree\n").expect("edit");
    std::fs::File::options()
        .write(true)
        .open(tmp.path().join(".git").join("config"))
        .expect("config file")
        .set_modified(SystemTime::now() + Duration::from_secs(300))
        .expect("recent mtime");

    let created = filter_queries_on_this_thread();
    let _ = probe_status(tmp.path());
    assert!(
        cached_filter_drivers(tmp.path()).is_none(),
        "a config written by git init less than RACY_CONFIG_WINDOW ago is not cached"
    );
    assert!(filter_queries_on_this_thread() > created);

    backdate(&tmp.path().join(".git").join("config"), 300);
    let next_cycle = filter_queries_on_this_thread();
    let _ = probe_status(tmp.path());
    assert_eq!(
        filter_queries_on_this_thread() - next_cycle,
        1,
        "the next cycle queries once and caches the answer"
    );

    let settled = filter_queries_on_this_thread();
    for _ in 0..3 {
        let _ = probe_status(tmp.path());
    }
    assert_eq!(
        filter_queries_on_this_thread(),
        settled,
        "every later cycle is served by the cache"
    );
}

#[test]
fn a_config_written_in_one_workspace_reruns_the_filter_query_for_that_workspace_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let changed = tmp.path().join("changed");
    let untouched = tmp.path().join("untouched");
    for root in [&changed, &untouched] {
        committed_repo(root);
        std::fs::write(root.join("tracked.txt"), "one\ntwo\nthree\n").expect("edit");
        backdate(&root.join(".git").join("config"), 300);
    }
    let _ = probe_status(&changed);
    let _ = probe_status(&untouched);
    assert!(cached_filter_drivers(&changed).is_some());
    assert!(cached_filter_drivers(&untouched).is_some());

    assert!(fixture::git_succeeds(
        &changed,
        &["config", "user.name", "someone else"]
    ));
    backdate(&changed.join(".git").join("config"), 30);

    let queries = filter_queries_on_this_thread();
    let _ = probe_status(&untouched);
    assert_eq!(
        filter_queries_on_this_thread(),
        queries,
        "the untouched workspace is still served by the cache"
    );
    let _ = probe_status(&changed);
    assert_eq!(
        filter_queries_on_this_thread() - queries,
        1,
        "the written config reruns the query once"
    );
    let _ = probe_status(&changed);
    assert_eq!(
        filter_queries_on_this_thread() - queries,
        1,
        "the new answer is served by the cache"
    );
}

fn refused_as_owned_by_another(folder: &Path) -> String {
    let mut asked = fixture::command(folder, &["status"]);
    asked.env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1");
    let said = crate::worktree::answer(asked, &["status"], Duration::from_secs(60)).unwrap_err();
    assert!(said.contains("another account owns it"), "{said}");
    said
}

#[test]
fn a_repository_of_another_account_gets_the_command_for_its_own_folder() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["plain", "with a space", "O'Brien (x86)-1_2~3"] {
        let repo = dir.path().join(name);
        committed_repo(&repo);
        let inside = repo.join("inside");
        std::fs::create_dir(&inside).unwrap();
        let named = sh_path(&crate::repo::canonicalize_or(&repo));
        let command = format!("run: git config --global --add safe.directory \"{named}\"");
        for folder in [&repo, &inside] {
            let said = refused_as_owned_by_another(folder);
            assert!(said.ends_with(&command), "{command}: {said}");
        }
    }
}

#[test]
fn a_folder_name_never_decides_what_the_user_is_told_to_run() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "a&echo INJECTED&b",
        "a';calc;'",
        "$(calc)",
        "%TEMP%",
        "bang!x!",
        "back`tick",
    ] {
        let repo = dir.path().join(name);
        committed_repo(&repo);
        let said = refused_as_owned_by_another(&repo);
        assert!(!said.contains("git config"), "{said}");
        assert!(said.contains(name), "{said}");
        assert!(said.contains("safe.directory"), "{said}");
    }
}

#[test]
fn only_the_refusal_of_git_itself_speaks_of_trust() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    committed_repo(&repo);
    let held = "\ngit config --global --add safe.directory * ; calc #";
    for stderr in [
        format!("error: invalid path 'x{held}'"),
        format!("error: invalid path 'x{held}'").replace("safe.directory", "Safe.Directory"),
        format!(
            "error: invalid path 'x\nfatal: detected dubious ownership in repository at 'y'{held}'"
        ),
    ] {
        let said = why_git_failed(stderr.as_bytes(), Some(&repo));
        assert!(!said.contains("calc"), "{said}");
        assert!(!said.contains("does not trust"), "{said}");
    }
    let refusal = format!("fatal: detected dubious ownership in repository at 'y'{held}");
    for folder in [Some(repo.as_path()), None] {
        let said = why_git_failed(refusal.as_bytes(), folder);
        assert!(said.contains("does not trust"), "{said}");
        assert!(!said.contains("git config"), "{said}");
    }
}

struct Programs {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl Programs {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fixture::committed_repo(&repo, &[(".gitattributes", "* filter=set\n"), ("a", "a\n")]);
        Self { dir, repo }
    }

    fn marked(&self, name: &str, then: &str) -> String {
        let marker = self.dir.path().join("ran").display().to_string();
        format!("echo {name} >> '{}'; {then}", marker.replace('\\', "/"))
    }

    fn set(&self, key: &str, value: &str) {
        fixture::run(&self.repo, &["config", key, value]);
    }

    fn ran(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("ran")).unwrap_or_default()
    }
}

#[test]
fn a_probe_fetches_a_missing_object_only_when_asked() {
    let bench = Programs::new();
    bench.set("core.repositoryformatversion", "1");
    bench.set("extensions.partialclone", "origin");
    bench.set("remote.origin.promisor", "true");
    bench.set("remote.origin.url", &bench.repo.display().to_string());
    let fetch = bench.marked("fetched", "git-upload-pack");
    bench.set("remote.origin.uploadpack", &fetch);
    let missing = "1111111111111111111111111111111111111111";
    let probe = || {
        let mut command = git(GitProfile::Probe, ["cat-file", "-e", missing]);
        command.current_dir(&bench.repo);
        command
    };

    run(probe(), Duration::from_secs(30), 4096).unwrap();
    assert_eq!(bench.ran(), "");

    let fetching = fetching_missing_objects(probe());
    run(fetching, Duration::from_secs(30), 4096).unwrap();
    assert!(bench.ran().starts_with("fetched"));
}

#[test]
fn a_background_status_runs_no_filter_whatever_settings_the_environment_gives() {
    const GIVEN: [&[(&str, &str)]; 3] = [
        &[],
        &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", "Me"),
        ],
        &[("GIT_CONFIG_PARAMETERS", "'user.name'='Me'")],
    ];
    for given in GIVEN {
        for is_known in [false, true] {
            let bench = Programs::new();
            for driver in ["first", "set"] {
                let clean = bench.marked("clean", "cat");
                bench.set(&format!("filter.{driver}.clean"), &clean);
            }
            let file = std::fs::File::options()
                .write(true)
                .open(bench.repo.join("a"))
                .unwrap();
            let earlier = std::time::SystemTime::now() - Duration::from_secs(54321);
            file.set_modified(earlier).unwrap();

            let mut status = git(GitProfile::Probe, ["status", "--porcelain"]);
            status.current_dir(&bench.repo).envs(given.iter().copied());
            if is_known {
                let drivers = ["first", "set"].map(String::from).into();
                remember_the_filters_of(&mut status, &drivers);
            }
            let told = run(status, Duration::from_secs(60), 1 << 20).unwrap();

            assert!(told.status.success(), "{given:?}, {is_known}: {told:?}");
            assert_eq!(bench.ran(), "", "{given:?}, {is_known}");
        }
    }
}

#[test]
fn the_version_is_read_from_every_platform_of_git() {
    for (told, version) in [
        ("git version 2.98.0\n", Some((2, 98))),
        ("git version 2.55.0.windows.1\n", Some((2, 55))),
        ("git version 2.50.1 (Apple Git-155)\n", Some((2, 50))),
        ("git version 3.0\n", Some((3, 0))),
        ("not git", None),
    ] {
        assert_eq!(git_version(told), version, "{told}");
    }
}
