use super::*;

const COMMITTED: &[(&str, &str)] = &[("a.txt", "a\n")];

const REASON: &str = "which is on a network share: trust the folder in Settings";

fn as_a_share(path: &Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    let (drive, below) = path.split_once(":/").unwrap();
    format!("//127.0.0.1/{drive}$/{below}")
}

fn a_share_is_served(bench: &Bench) -> bool {
    let served = std::fs::read_dir(as_a_share(&bench.at("home"))).is_ok();
    if !served {
        eprintln!("skipped: this computer does not serve its drives over loopback");
    }
    served
}

fn use_settings(bench: &Bench, settings: &[(&str, String)]) {
    let settings = settings
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    crate::directory_env::publish(vec![(bench.at(""), settings)]);
}

fn use_settings_file(bench: &Bench, content: &str) {
    let file = bench.at("settings");
    std::fs::write(&file, content).unwrap();
    use_settings(bench, &[("GIT_CONFIG_GLOBAL", file.display().to_string())]);
}

fn list_status(repo: &Path) -> Result<(), String> {
    let options = StatusOptions {
        untracked: UntrackedFiles::All,
        ignore_submodules: None,
        scope: StatusScope::Repository,
        output_cap: 1 << 20,
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    crate::status::status(repo, &options, deadline).map(drop)
}

fn diff(repo: &Path) -> Result<(), String> {
    let diff = git(GitProfile::Probe, ["diff", "--stat"]);
    let mut diff = diff;
    diff.current_dir(repo);
    crate::command::run(diff, Duration::from_secs(30), 1 << 20)
        .map(drop)
        .map_err(|error| error.to_string())
}

#[test]
fn settings_kept_on_a_share_are_refused_by_name_whatever_git_is_asked() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let made = worktree::create_branch_checkout(&repo, "made", None).unwrap();
    write(&made.path, "a.txt", "changed\n");
    let kept = bench.at("company");
    write(&kept, "gitconfig", "[user]\n\tname = Of the share\n");
    write(&kept, "ignore", "private.local\n");
    bench.give_to_a_sandbox(&repo);
    bench.give_to_a_sandbox(&bench.at("worktrees"));
    let share = as_a_share(&kept);
    let global = |file: String| vec![("GIT_CONFIG_GLOBAL", file)];
    let naming = |name: &str, content: String| {
        write(&bench.at("named"), name, &content);
        global(bench.at("named").join(name).display().to_string())
    };

    for (settings, file) in [
        (global(format!("{share}/gitconfig")), "gitconfig"),
        (vec![("XDG_CONFIG_HOME", share.clone())], r"git\ignore"),
        (
            naming(
                "include",
                format!("[include]\n\tpath = {share}/gitconfig\n"),
            ),
            "gitconfig",
        ),
        (
            naming("missing", format!("[include]\n\tpath = {share}/none\n")),
            "none",
        ),
        (
            naming(
                "rules",
                format!("[core]\n\texcludesFile = {share}/ignore\n"),
            ),
            "ignore",
        ),
        (
            naming(
                "marks",
                format!("[core]\n\tattributesFile = {share}/marks\n"),
            ),
            "marks",
        ),
    ] {
        use_settings(&bench, &settings);
        let refusals = [
            ("status", list_status(&repo)),
            ("diff", diff(&repo)),
            ("name", worktree::validate_branch_name(&repo, "new")),
            (
                "create",
                worktree::create_branch_checkout(&repo, "new", None).map(drop),
            ),
            (
                "remove",
                worktree::snapshot_and_remove(&repo, &made.path).map(drop),
            ),
        ];
        for (asked, refusal) in refusals {
            let refusal = refusal.err().unwrap_or_default();
            assert!(
                refusal.contains(REASON) && refusal.replace('/', r"\").contains(file),
                "{asked}, {settings:?}: {refusal:?}"
            );
        }
    }
    assert!(made.path.join("a.txt").is_file());
}

#[test]
fn a_worktree_beside_an_open_pane_is_refused_when_settings_are_on_a_share() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let share = as_a_share(&bench.at("company"));
    use_settings_file(
        &bench,
        &format!("[core]\n\texcludesFile = {share}/ignore\n"),
    );
    bench.give_to_a_sandbox(&repo);
    let _pane = super::super::beside::claim_as_a_pane(&bench.home(), &repo);

    let refusal = worktree::create_branch_checkout(&repo, "new", None)
        .map(drop)
        .unwrap_err();

    assert!(refusal.contains(REASON), "{refusal}");
}

#[test]
fn a_home_on_a_share_is_refused_however_it_is_named() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    bench.give_to_a_sandbox(&repo);
    let home = as_a_share(&bench.at("company"));
    let (computer, folder) = home.split_at(home.find("$/").map(|at| at - 2).unwrap());

    for named_by in [
        vec![("HOME", home.as_str())],
        vec![("HOMEDRIVE", computer), ("HOMEPATH", folder)],
    ] {
        let mut command = git(GitProfile::Probe, ["status"]);
        command
            .current_dir(&repo)
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("HOME")
            .envs(named_by.iter().copied());
        let refusal = crate::command::run(command, Duration::from_secs(30), 1 << 20)
            .map(drop)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains(REASON), "{named_by:?}: {refusal}");
    }
}

#[test]
fn a_file_missing_on_a_local_drive_is_skipped_as_git_does() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let missing = bench.at("none").display().to_string().replace('\\', "/");
    let settings = format!(
        "[include]\n\tpath = {missing}\n[core]\n\texcludesFile = {missing}\n\
         \tattributesFile = {missing}\n"
    );
    use_settings_file(&bench, &settings);
    bench.give_to_a_sandbox(&repo);

    list_status(&repo).unwrap();
    diff(&repo).unwrap();
    worktree::create_branch_checkout(&repo, "new", None).unwrap();
}

#[test]
fn a_file_of_the_user_that_a_pane_can_write_still_opens_no_share() {
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let bench = Bench::new();
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let planted = format!(
        "[include]\n\tpath = {0}\n[core]\n\texcludesFile = {0}\n",
        share.path()
    );
    write(&repo, "shared.gitconfig", &planted);
    let included = repo.join("shared.gitconfig").display().to_string();
    let included = included.replace('\\', "/");
    use_settings_file(&bench, &format!("[include]\n\tpath = {included}\n"));

    let ordinary = share.visits_during(|| status(&repo));
    bench.give_to_a_sandbox(&repo);
    let restricted = share.visits_during(|| status(&repo));

    assert!(ordinary > 0);
    assert_eq!(restricted, 0);
}

#[test]
fn settings_a_pane_swaps_for_a_link_to_a_share_open_no_share() {
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let untouched = LinkPaneflowNeverOpens::in_the_folder_of(&bench);
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    write(&repo, "plain", "[user]\n\tname = Of the user\n");
    let (plain, shared) = (repo.join("plain"), repo.join("shared"));
    link_to(&share.path(), &shared);
    link_to(shared.to_str().unwrap(), &bench.at("gitconfig"));
    let file = bench.at("gitconfig").display().to_string();
    use_settings(&bench, &[("GIT_CONFIG_GLOBAL", file)]);
    let ordinary = share.visits_during(|| status(&repo));
    bench.give_to_a_sandbox(&repo);
    let done = Arc::new(AtomicBool::new(false));
    let is_done = Arc::clone(&done);
    let target = share.path().replace('/', r"\");
    let pane = std::thread::spawn(move || {
        let mut swaps = 0;
        while !is_done.load(Ordering::Relaxed) {
            for to in [plain.as_os_str(), std::ffi::OsStr::new(&target)] {
                let next = shared.with_extension("next");
                let _ = std::fs::remove_file(&next);
                let _ = std::os::windows::fs::symlink_file(to, &next);
                swaps += usize::from(std::fs::rename(&next, &shared).is_ok());
            }
        }
        swaps
    });

    let visits = share.visits_during(|| (0..60).for_each(|_| status(&repo)));
    done.store(true, Ordering::Relaxed);
    let swaps = pane.join().unwrap();

    assert!(ordinary > 0);
    assert!(swaps > 100, "{swaps}");
    assert_eq!(visits, 0, "{}", untouched.who_else_may_have_come());
}

#[test]
fn a_restricted_repository_on_a_share_is_refused_with_the_reason() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let repo = PathBuf::from(as_a_share(&repo).replace('/', "\\"));
    bench.give_to_a_sandbox(&repo);

    for refusal in [
        worktree::create_branch_checkout(&repo, "new", None).map(drop),
        worktree::validate_branch_name(&repo, "new"),
        worktree::list_worktrees(&repo).map(drop),
    ] {
        let refusal = refusal.unwrap_err();
        assert!(refusal.contains("is not on a local drive"), "{refusal}");
    }
}
