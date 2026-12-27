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

#[test]
fn a_repository_opened_on_a_share_is_held_and_changed_while_a_pane_is_elsewhere() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let local = bench.repo("repo");
    bench.plant_commands_in(&local.join(".git"));
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));
    let shared = as_a_share(&local);
    let trusted = format!("%(prefix)/{shared}");
    let trust = ["config", "--global", "safe.directory", &trusted];
    fixture::run(&local, &trust);
    let repo = PathBuf::from(shared.replace('/', "\\"));

    let made = worktree::create_branch_checkout(&repo, "made", None).unwrap();
    assert!(made.path.join("a.txt").is_file());
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 2);
    let hold = crate::work_tree::hold(&repo, &repo).unwrap();
    assert!(!hold.is_restricted());
    assert!(hold.git_directory().is_some());
    drop(hold);
    list_status(&repo).unwrap();
    worktree::switch_checkout(&repo, "other", None).unwrap();

    assert_eq!(
        std::fs::read_to_string(local.join("a.txt")).unwrap(),
        "other\n"
    );
    let ran = bench.ran();
    for kept in ["smudge", "hook-file"] {
        assert!(ran.iter().any(|name| name == kept), "{kept}: {ran:?}");
    }
}

#[test]
fn settings_the_user_keeps_on_a_share_still_apply_when_a_pane_has_a_worktree() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let pane = bench.at("pane");
    let checkout = pane.display().to_string();
    fixture::run(&repo, &["worktree", "add", "-q", "--detach", &checkout]);
    bench.give_to_a_sandbox(&pane);
    let kept = bench.at("company");
    let share = as_a_share(&kept);
    let marks = bench.at("marks").display().to_string().replace('\\', "/");
    let hook = format!("#!/bin/sh\ngit config user.name >> '{marks}'\n");
    write(&kept, "hooks/post-checkout", &hook);
    let named = "[include]\n\tpath = more\n";
    write(&kept, "gitconfig", named);
    let more = format!(
        "[user]\n\tname = Of the share\n[core]\n\thooksPath = {marks}-hooks\n\texcludesFile = {share}/ignore\n"
    );
    write(&kept, "more", &more);
    write(&bench.at("marks-hooks"), "post-checkout", &hook);
    write(&kept, "ignore", "private.local\n");
    write(&repo, "private.local", "x\n");
    use_settings(
        &bench,
        &[("GIT_CONFIG_GLOBAL", format!("{share}/gitconfig"))],
    );

    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 2);
    worktree::create_branch_checkout(&repo, "made", None).unwrap();
    let mut ask = git(GitProfile::Probe, ["check-ignore", "private.local"]);
    ask.current_dir(&repo);
    let ignored = crate::command::run(ask, Duration::from_secs(30), 1 << 20).unwrap();
    assert!(ignored.status.success(), "{ignored:?}");

    assert_eq!(
        std::fs::read_to_string(bench.at("marks")).unwrap(),
        "Of the share\n"
    );
}

#[test]
fn a_drive_this_computer_shares_with_itself_is_followed_as_the_drive() {
    let bench = Bench::new();
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));
    let hooks = as_a_share(&bench.at("pane")) + "/hooks";
    for name in ["127.0.0.1", "localhost"] {
        let hooks = hooks.replace("127.0.0.1", name);
        fixture::run(&repo, &["config", "core.hooksPath", &hooks]);
        assert!(a_sandbox_reaches(&repo), "{name}");
    }
}

#[test]
fn hooks_the_user_keeps_on_a_share_are_never_looked_at() {
    let bench = Bench::new();
    let kept = bench.at("company");
    std::fs::create_dir(&kept).unwrap();
    let share = as_a_share(&kept).replace("127.0.0.1", "0--1.ipv6-literal.net");
    if std::fs::read_dir(&share).is_err() {
        eprintln!("skipped: this computer does not serve its drives over loopback");
        return;
    }
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));
    let into_the_pane = bench.at("pane").display().to_string().replace('\\', "/");
    let config = format!("[core]\n\thooksPath = {into_the_pane}\n");
    write(&kept, "config", &config);
    fixture::run(&repo, &["config", "core.hooksPath", &share]);

    assert!(!a_sandbox_reaches(&repo), "a file of the share was read");
    list_status(&repo).unwrap();
}

fn a_pane_elsewhere(bench: &Bench) {
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));
}

fn name_of_the_user(repo: &Path, prepare: impl FnOnce(&mut Command)) -> String {
    let mut ask = git(GitProfile::UserAction, ["config", "user.name"]);
    ask.current_dir(repo);
    prepare(&mut ask);
    let answer = crate::command::run(ask, Duration::from_secs(30), 1 << 20).unwrap();
    String::from_utf8_lossy(&answer.stdout).trim().to_string()
}

fn use_and_change(repo: &Path) {
    list_status(repo).unwrap();
    diff(repo).unwrap();
    let made = worktree::create_branch_checkout(repo, "made", None).unwrap();
    assert!(made.path.join("a.txt").is_file());
    assert_eq!(worktree::list_worktrees(repo).unwrap().len(), 2);
}

#[test]
fn a_repository_whose_git_directory_is_on_a_share_works_while_a_pane_is_elsewhere() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let kept = bench.at("kept.git");
    std::fs::rename(repo.join(".git"), &kept).unwrap();
    write(&repo, ".git", &format!("gitdir: {}\n", as_a_share(&kept)));
    fixture::run(&repo, &["config", "--global", "safe.directory", "*"]);
    a_pane_elsewhere(&bench);

    use_and_change(&repo);
}

#[test]
fn a_file_of_a_share_the_repository_includes_applies_while_a_pane_is_elsewhere() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let kept = bench.at("company");
    write(&kept, "gitconfig", "[user]\n\tname = Of the share\n");
    let included = as_a_share(&kept) + "/gitconfig";
    fixture::run(&repo, &["config", "include.path", &included]);
    a_pane_elsewhere(&bench);

    use_and_change(&repo);
    assert_eq!(name_of_the_user(&repo, |_| ()), "Of the share");
}

#[test]
fn a_home_on_a_share_that_holds_one_settings_file_works_while_a_pane_is_elsewhere() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let kept = bench.at("company");
    write(&kept, ".gitconfig", "[user]\n\tname = Of the share\n");
    a_pane_elsewhere(&bench);

    let name = name_of_the_user(&repo, |ask| {
        ask.env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("XDG_CONFIG_HOME")
            .env("HOME", as_a_share(&kept));
    });

    assert_eq!(name, "Of the share");
}

fn visits_of_a_share_a_pane_names(
    share: &WatchedShare,
    by_the_user: bool,
    after_every_check: bool,
    listed: bool,
) -> usize {
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, COMMITTED);
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    let included = pane.join("config").display().to_string().replace('\\', "/");
    if by_the_user {
        use_settings_file(&bench, &format!("[include]\n\tpath = {included}\n"));
    } else {
        fixture::run(&repo, &["config", "include.path", &included]);
    }
    if listed {
        bench.give_to_a_sandbox(&pane);
    }
    let named = share.path();
    let settings = format!(
        "[include]\n\tpath = {named}\n[core]\n\texcludesFile = {named}\n\
         \tattributesFile = {named}\n\thooksPath = {named}\n"
    );
    let _pane = PaneAtWork::on(move |moment| match moment {
        Moment::BeforeTheCheck if after_every_check => {
            let _ = std::fs::remove_file(pane.join("config"));
        }
        _ => write(&pane, "config", &settings),
    });
    if !after_every_check {
        crate::hardening::act_as_a_live_pane(Moment::BeforeGit);
    }
    share.visits_during(|| {
        status(&repo);
        let _ = worktree::is_clean(&repo);
        let _ = diff(&repo);
        let _ = worktree::create_branch_checkout(&repo, "new", None);
    })
}

#[test]
fn settings_led_into_a_pane_open_no_share_the_pane_names() {
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    for by_the_user in [false, true] {
        for after_every_check in [false, true] {
            let visits = |listed| {
                visits_of_a_share_a_pane_names(&share, by_the_user, after_every_check, listed)
            };
            let told = format!("by the user {by_the_user}, late {after_every_check}");
            assert!(visits(false) > 0, "{told}");
            assert_eq!(visits(true), 0, "{told}");
        }
    }
}
