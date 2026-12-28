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

#[test]
fn what_the_user_keeps_on_a_share_works_as_before_while_a_pane_is_elsewhere() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let lender = bench.at("company/lender");
    fixture::committed_repo(&lender, &[("b.txt", "b\n")]);
    let lent = as_a_share(&lender.join(".git/objects"));
    write(&repo, ".git/objects/info/alternates", &format!("{lent}\n"));
    let there = as_a_share(&bench.at("company/checkout"));
    fixture::run(&repo, &["config", "--global", "safe.directory", "*"]);
    fixture::run(&repo, &["worktree", "add", "-q", "--detach", &there]);
    write(&bench.at("company"), "words", "from the share\n");
    let words = as_a_share(&bench.at("company/words"));
    let marks = text_with_slashes(&bench.at("marks"));
    let hook = format!("#!/bin/sh\ncat '{words}' >> '{marks}'\n");
    write(&repo, ".git/hooks/post-checkout", &hook);
    a_pane_elsewhere(&bench);

    let lent_commit = fixture::run(&lender, &["rev-parse", "HEAD"]);
    let mut read = git(GitProfile::Probe, ["cat-file", "-e", lent_commit.trim()]);
    read.current_dir(&repo);
    let read = crate::command::run(read, Duration::from_secs(30), 1 << 20).unwrap();
    assert!(read.status.success(), "{read:?}");
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 2);
    list_status(Path::new(&there.replace('/', r"\"))).unwrap();
    worktree::switch_checkout(&repo, "other", None).unwrap();
    worktree::create_branch_checkout(&repo, "made", None).unwrap();

    assert_eq!(
        std::fs::read_to_string(bench.at("marks")).unwrap(),
        "from the share\nfrom the share\n"
    );
}

fn text_with_slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn worktree_in_a_pane(bench: &Bench, repo: &Path) {
    let pane = bench.at("pane");
    let checkout = text_with_slashes(&pane.join("checkout"));
    fixture::run(repo, &["worktree", "add", "-q", "--detach", &checkout]);
    bench.give_to_a_sandbox(&pane);
}

#[test]
fn a_list_that_needs_a_share_and_leads_into_a_pane_is_refused_with_the_way_out() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let repo = bench.repo("repo");
    let there = as_a_share(&bench.at("company"));
    fixture::run(&repo, &["config", "--global", "safe.directory", "*"]);
    worktree_in_a_pane(&bench, &repo);
    fixture::run(&repo, &["worktree", "add", "-q", "--detach", &there]);

    let refusal = worktree::list_worktrees(&repo).unwrap_err();
    list_status(&repo).unwrap();

    for part in [
        "company",
        "is on a network share",
        "pane (close that pane, then trust its folder in Settings, Worktrees)",
    ] {
        assert!(refusal.contains(part), "{part}: {refusal}");
    }
    assert_eq!(
        std::fs::read_dir(repo.join(".git/worktrees"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn a_repository_that_leads_into_a_pane_keeps_its_hooks_and_says_why_a_share_is_missing() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    worktree_in_a_pane(&bench, &repo);
    let lent = text_with_slashes(&bench.at("pane/objects"));
    write(&repo, ".git/objects/info/alternates", &format!("{lent}\n"));
    let marks = text_with_slashes(&bench.at("marks"));
    let words = as_a_share(&bench.at("home"));
    let hook = format!("#!/bin/sh\necho ran >> '{marks}'\nls '{words}' >/dev/null\n");
    write(&repo, ".git/hooks/post-checkout", &hook);

    let made = worktree::create_branch_checkout(&repo, "made", None)
        .map(drop)
        .unwrap_err();
    let switched = worktree::switch_checkout(&repo, "other", None).unwrap_err();
    let detached = worktree::create_detached_checkout(&repo, Some("other"))
        .map(drop)
        .unwrap_err();

    assert_eq!(
        std::fs::read_to_string(bench.at("marks")).unwrap(),
        "ran\nran\nran\n"
    );
    for (told, done) in [
        (&made, "The worktree itself is made, and stays at"),
        (&switched, "the folder is now on other"),
        (&detached, "The worktree itself is made, and stays at"),
    ] {
        assert!(told.contains("kept Git off network shares"), "{told}");
        assert!(told.contains(done), "{told}");
    }
}

fn with_a_share_in_path(bench: &Bench) {
    let shared = as_a_share(&bench.at("home")).replace('/', r"\");
    let path = std::env::var("PATH").unwrap();
    use_settings(bench, &[("PATH", format!("{shared};{path}"))]);
}

#[test]
fn a_share_in_path_is_no_share_git_needs() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    fixture::committed_repo(&pane.join("lender"), COMMITTED);
    let lent = text_with_slashes(&pane.join("lender/.git/objects"));
    write(&repo, ".git/objects/info/alternates", &format!("{lent}\n"));
    fixture::link_directory(&pane, &repo.join("untracked"));
    bench.give_to_a_sandbox(&pane);
    with_a_share_in_path(&bench);

    use_and_change(&repo);
    assert!(!worktree::list_branches(&repo).unwrap().is_empty());
    worktree::switch_checkout(&repo, "other", None).unwrap();
}

#[test]
fn a_repository_on_a_share_that_leads_into_a_pane_is_refused_with_the_way_out_to_reads_too() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let local = bench.repo("repo");
    worktree_in_a_pane(&bench, &local);
    let lent = text_with_slashes(&bench.at("pane/objects"));
    write(&local, ".git/objects/info/alternates", &format!("{lent}\n"));
    fixture::run(&local, &["config", "--global", "safe.directory", "*"]);
    let repo = PathBuf::from(as_a_share(&local).replace('/', r"\"));
    let soon = Instant::now() + Duration::from_secs(60);
    let stat = crate::worktree_diff::diff_stat_listing(&repo, "HEAD", soon, 1 << 20);

    for refusal in [
        list_status(&repo).unwrap_err(),
        diff(&repo).unwrap_err(),
        stat.map(drop).unwrap_err(),
        worktree::switch_checkout(&repo, "other", None).unwrap_err(),
    ] {
        assert!(refusal.contains("is on a network share"), "{refusal}");
        assert!(refusal.contains("in Settings, Worktrees)"), "{refusal}");
    }
}

#[test]
fn a_work_tree_with_too_many_folders_to_check_is_taken_for_a_lead_unless_they_are_ignored() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    for name in 0..700 {
        std::fs::create_dir_all(repo.join(format!("many/{name}"))).unwrap();
    }
    write(&repo, "many/a.txt", "");
    a_pane_elsewhere(&bench);
    let words = as_a_share(&bench.at("home"));
    let hook = format!("#!/bin/sh\nls '{words}' >/dev/null\n");
    write(&repo, ".git/hooks/post-checkout", &hook);

    let refusal = worktree::switch_checkout(&repo, "other", None).unwrap_err();
    write(&repo, ".git/info/exclude", "many/\n");
    worktree::switch_checkout(&repo, "main", None).unwrap();

    assert!(refusal.contains("too many folders to check"), "{refusal}");
}

fn installed_from_a_pane(bench: &Bench, repo: &Path) -> PathBuf {
    let pane = bench.at("pane");
    write(&pane, "lib/index.js", "from the pane\n");
    write(repo, ".gitignore", "node_modules/\n");
    fixture::run(repo, &["add", ".gitignore"]);
    fixture::run(repo, &["commit", "-q", "-m", "rules"]);
    fixture::run(repo, &["branch", "-q", "-f", "other"]);
    std::fs::create_dir(repo.join("node_modules")).unwrap();
    fixture::link_directory(&pane.join("lib"), &repo.join("node_modules/lib"));
    let company = bench.at("company");
    write(&company, "gitconfig", "[user]\n\tname = Of the share\n");
    let settings = as_a_share(&company.join("gitconfig"));
    use_settings(bench, &[("GIT_CONFIG_GLOBAL", settings)]);
    bench.give_to_a_sandbox(&pane);
    company
}

fn change_through(repo: &Path, branch: &str, change: impl FnOnce()) {
    fixture::run(repo, &["switch", "-q", "-c", branch]);
    change();
    fixture::run(repo, &["commit", "-q", "-m", branch]);
    fixture::run(repo, &["switch", "-q", "main"]);
}

#[test]
fn an_ignored_folder_linked_to_a_pane_stops_nothing_git_does_beside_it() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let company = installed_from_a_pane(&bench, &repo);
    change_through(&repo, "more-rules", || {
        write(&repo, ".gitignore", "node_modules/\ntarget/\n");
        fixture::run(&repo, &["add", ".gitignore"]);
    });
    let stat = || {
        let soon = Instant::now() + Duration::from_secs(60);
        crate::worktree_diff::diff_stat_listing(&repo, "HEAD", soon, 1 << 20).map(drop)
    };

    list_status(&repo).unwrap();
    diff(&repo).unwrap();
    stat().unwrap();
    worktree::switch_checkout(&repo, "other", None).unwrap();
    worktree::switch_checkout(&repo, "more-rules", None).unwrap();
    worktree::switch_checkout(&repo, "new", Some("other")).unwrap();
    worktree::create_branch_checkout(&repo, "made", None).unwrap();

    fixture::run(&repo, &["switch", "-q", "main"]);
    write(&repo, ".gitignore", "");
    fixture::run(&repo, &["commit", "-q", "-a", "-m", "none"]);
    write(&company, "ignore", "node_modules/\n");
    let rules = as_a_share(&company.join("ignore"));
    write(
        &company,
        "gitconfig",
        &format!("[core]\n\texcludesFile = {rules}\n"),
    );
    list_status(&repo).unwrap();
    stat().unwrap();
}

#[test]
fn a_switch_that_brings_an_ignored_folder_linked_to_a_pane_back_to_git_is_refused() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let repo = bench.repo("repo");
    installed_from_a_pane(&bench, &repo);
    let blob = fixture::run(&repo, &["hash-object", "-w", "a.txt"]);
    for (branch, path) in [
        ("tracks", "node_modules/lib/index.js"),
        ("tracks-in-capitals", "Node_Modules/lib/index.js"),
        ("tracks-a-file", "node_modules"),
    ] {
        let entry = format!("100644,{},{path}", blob.trim());
        fixture::run(&repo, &["update-index", "--add", "--cacheinfo", &entry]);
        let tree = fixture::run(&repo, &["write-tree"]);
        fixture::run(&repo, &["read-tree", "HEAD"]);
        let made = ["commit-tree", "-p", "HEAD", "-m", branch, tree.trim()];
        let made = fixture::run(&repo, &made);
        fixture::run(&repo, &["branch", "-q", branch, made.trim()]);
    }
    change_through(&repo, "ignores-less", || {
        write(&repo, ".gitignore", "target/\n");
        fixture::run(&repo, &["add", ".gitignore"]);
    });

    for branch in [
        "tracks",
        "tracks-in-capitals",
        "tracks-a-file",
        "ignores-less",
    ] {
        let refusal = worktree::switch_checkout(&repo, branch, None).unwrap_err();
        assert!(
            refusal.contains("Git also needs") && refusal.contains("in Settings, Worktrees)"),
            "{branch}: {refusal}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(bench.at("pane/lib/index.js")).unwrap(),
        "from the pane\n"
    );
}

#[test]
fn a_pane_that_ignores_its_own_folder_does_not_hide_a_link_to_it() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let company = bench.at("company");
    write(&company, "gitconfig", "[user]\n\tname = Of the share\n");
    let settings = as_a_share(&company.join("gitconfig"));
    use_settings(&bench, &[("GIT_CONFIG_GLOBAL", settings)]);
    let pane = bench.at("pane");
    write(&pane, ".gitignore", "*\n");
    write(&pane, "in/deep/a.txt", "");
    bench.give_to_a_sandbox(&pane);
    let link_to = |target: &str, link: PathBuf| {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        fixture::link_directory(&bench.at(target), &link);
    };
    type Layout<'a> = (&'a str, bool, &'a dyn Fn(&Path));
    let layouts: [Layout<'_>; 9] = [
        ("a link", false, &|repo| link_to("pane", repo.join("lib"))),
        ("a link in an ordinary folder", false, &|repo| {
            link_to("pane", repo.join("vendor/lib"));
        }),
        ("a link in a nested repository", false, &|repo| {
            fixture::committed_repo(&repo.join("nested"), COMMITTED);
            link_to("pane", repo.join("nested/lib"));
        }),
        ("a link behind a link", false, &|repo| {
            let between = repo.with_extension("between");
            std::fs::create_dir(&between).unwrap();
            fixture::link_directory(&bench.at("pane/in"), &between.join("lib"));
            write(&between, ".gitignore", "*\n");
            fixture::link_directory(&between, &repo.join("lib"));
        }),
        ("rules that are a link", false, &|repo| {
            write(repo, "vendor/a.txt", "");
            let rules = bench.at("pane/.gitignore");
            std::os::windows::fs::symlink_file(rules, repo.join("vendor/.gitignore")).unwrap();
        }),
        ("ignored rules that are a link", false, &|repo| {
            write(repo, ".git/info/exclude", ".gitignore\n");
            let rules = bench.at("pane/.gitignore");
            std::os::windows::fs::symlink_file(rules, repo.join(".gitignore")).unwrap();
        }),
        ("a link the repository ignores", true, &|repo| {
            write(repo, ".gitignore", "/lib/\n");
            link_to("pane", repo.join("lib"));
        }),
        (
            "a link in a folder that ignores all it holds",
            true,
            &|repo| {
                write(repo, "env/.gitignore", "*\n");
                link_to("pane", repo.join("env/lib"));
            },
        ),
        ("a link deep in such a folder", true, &|repo| {
            write(repo, "env/.gitignore", "*\n");
            link_to("pane", repo.join("env/in/lib"));
        }),
    ];
    let mut wrong = Vec::new();
    for (number, (name, is_let_through, make)) in layouts.into_iter().enumerate() {
        let repo = bench.repo(&format!("repo-{number}"));
        fixture::run(&repo, &["branch", "-q", "-f", "other", "main"]);
        write(&repo, "more/.gitignore", "x\n");
        change_through(&repo, "more-rules", || {
            fixture::run(&repo, &["add", "more"]);
        });
        make(&repo);
        let answers = [
            ("status", list_status(&repo)),
            ("diff", diff(&repo)),
            (
                "switch",
                worktree::switch_checkout(&repo, "more-rules", None),
            ),
        ];
        for (asked, answer) in answers {
            let is_refused = answer.as_ref().is_err_and(|error| {
                error.contains("Git also needs") && error.contains("in Settings, Worktrees)")
            });
            if is_refused == is_let_through || (is_let_through && answer.is_err()) {
                wrong.push(format!("{name}, {asked}: {answer:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_folder_that_ignores_all_it_holds_stays_ignored_when_a_switch_changes_other_rules() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let repo = bench.repo("repo");
    installed_from_a_pane(&bench, &repo);
    change_through(&repo, "more-rules", || {
        write(&repo, ".gitignore", "node_modules/\ntarget/\n");
        fixture::run(&repo, &["add", ".gitignore"]);
    });
    write(&repo, "env/.gitignore", "*\n");
    fixture::link_directory(&bench.at("pane/lib"), &repo.join("env/lib"));

    worktree::switch_checkout(&repo, "more-rules", None).unwrap();
}

struct OtherName {
    said: &'static str,
    ignored: &'static str,
    link: &'static str,
    tracked: fn(&Path) -> String,
}

const OTHER_NAMES: [OtherName; 9] = [
    OtherName {
        said: "its short name",
        ignored: "node_modules/",
        link: "node_modules/lib",
        tracked: |repo| format!("{}/lib/ready", short_name_in(repo, "node_modules")),
    },
    OtherName {
        said: "the short name of the link",
        ignored: "/long folder/",
        link: "long folder",
        tracked: |repo| format!("{}/ready", short_name_in(repo, "long folder")),
    },
    OtherName {
        said: "the short name of a name that is not in capitals",
        ignored: "node_modules/",
        link: "node_modules/lib",
        tracked: |repo| {
            let short = short_name_in(repo, "node_modules").to_lowercase();
            format!("{short}/lib/ready")
        },
    },
    OtherName {
        said: "other letter case",
        ignored: "/lib/",
        link: "lib",
        tracked: |_| "Lib/ready".into(),
    },
    OtherName {
        said: "other letter case beyond ASCII",
        ignored: "/\u{e9}t\u{e9}/",
        link: "\u{e9}t\u{e9}",
        tracked: |_| "\u{c9}t\u{c9}/ready".into(),
    },
    OtherName {
        said: "a dot at the end",
        ignored: "/lib/",
        link: "lib",
        tracked: |_| "lib./ready".into(),
    },
    OtherName {
        said: "the stream that lists a folder",
        ignored: "node_modules/",
        link: "node_modules/lib",
        tracked: |_| "node_modules::$INDEX_ALLOCATION/lib/ready".into(),
    },
    OtherName {
        said: "a backslash",
        ignored: "node_modules/",
        link: "node_modules/lib",
        tracked: |_| r"node_modules\lib/ready".into(),
    },
    OtherName {
        said: "a junction beside it",
        ignored: "/vendor/lib/",
        link: "vendor/lib",
        tracked: |repo| {
            write(repo, "vendor/a.txt", "");
            fixture::link_directory(&repo.join("vendor"), &repo.join("other"));
            "other/lib/ready".into()
        },
    },
];

fn short_name_in(repo: &Path, name: &str) -> String {
    let short = super::super::short_name(&repo.join(name)).unwrap();
    short.file_name().unwrap().to_str().unwrap().to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackedIn {
    TheIndex,
    TheTarget,
}

fn track_as_ready(repo: &Path, path: &str, tracked_in: TrackedIn) {
    let blob = fixture::run(repo, &["hash-object", "-w", "a.txt"]);
    let entry = format!("100644,{},{path}", blob.trim());
    fixture::run(repo, &["branch", "-q", "-f", "other", "HEAD"]);
    fixture::run(repo, &["update-index", "--add", "--cacheinfo", &entry]);
    let tree = fixture::run(repo, &["write-tree"]);
    let made = ["commit-tree", "-p", "HEAD", "-m", "tracks", tree.trim()];
    let made = fixture::run(repo, &made);
    if tracked_in == TrackedIn::TheIndex {
        fixture::run(repo, &["update-ref", "HEAD", made.trim()]);
    } else {
        fixture::run(repo, &["read-tree", "HEAD"]);
        fixture::run(repo, &["branch", "-q", "-f", "other", made.trim()]);
    }
}

fn visits_under_another_name(
    name: &OtherName,
    tracked_in: TrackedIn,
    settings_on_a_share: bool,
    is_a_pane: bool,
    act: fn(&Path) -> Result<(), String>,
) -> (usize, Result<(), String>) {
    let share = WatchedShare::with_child(".git");
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let repo = bench.at("repo");
    let rules = format!("{}\n", name.ignored);
    fixture::committed_repo(&repo, &[("a.txt", "a\n"), (".gitignore", &rules)]);
    for key in ["core.ignorecase", "core.protectNTFS"] {
        fixture::run(&repo, &["config", key, "false"]);
    }
    let shown = bench.at("pane/shown");
    write(&shown, "ready", "a\n");
    let link = repo.join(name.link);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    fixture::link_directory(&shown, &link);
    track_as_ready(&repo, &(name.tracked)(&repo), tracked_in);
    if settings_on_a_share {
        let company = bench.at("company");
        write(&company, "gitconfig", "[user]\n\tname = Of the share\n");
        let settings = as_a_share(&company.join("gitconfig"));
        use_settings(&bench, &[("GIT_CONFIG_GLOBAL", settings)]);
    }
    if is_a_pane {
        bench.give_to_a_sandbox(&bench.at("pane"));
    }
    let named = share.path().replace('/', r"\");
    let above = Path::new(&named).parent().unwrap().to_path_buf();
    let _pane = PaneAtWork::on(move |moment| {
        if moment == Moment::BeforeGit && !shown.is_symlink() {
            std::fs::remove_dir_all(&shown).unwrap();
            std::os::windows::fs::symlink_dir(&above, &shown).unwrap();
        }
    });
    let mut answer = Ok(());
    let visits = share.visits_during(|| answer = act(&repo));
    (visits, answer)
}

type Act = fn(&Path) -> Result<(), String>;

fn opens_no_share_under_another_name(tracked_in: TrackedIn, acts: &[(&str, bool, Act)]) {
    if !a_share_is_served(&Bench::new()) || !WatchedShare::open().this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let mut wrong = Vec::new();
    for name in &OTHER_NAMES {
        let mut goes_there = false;
        for (asked, settings_on_a_share, act) in acts {
            let visits = |is_a_pane| {
                visits_under_another_name(name, tracked_in, *settings_on_a_share, is_a_pane, *act)
            };
            goes_there = goes_there || visits(false).0 > 0;
            let (visits, answer) = visits(true);
            if visits > 0 {
                wrong.push(format!(
                    "{}, {asked}: {visits} visits, {answer:?}",
                    name.said
                ));
            }
        }
        let depends_on_what_git_compares = name.said.starts_with("other letter case");
        if !goes_there && !(depends_on_what_git_compares && tracked_in == TrackedIn::TheTarget) {
            wrong.push(format!("{}: Git never goes there", name.said));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_ignored_folder_the_index_tracks_under_another_name_opens_no_share_a_pane_picks() {
    opens_no_share_under_another_name(
        TrackedIn::TheIndex,
        &[
            ("status", true, list_status),
            ("diff", true, diff),
            ("switch", false, |repo| {
                worktree::switch_checkout(repo, "other", None)
            }),
        ],
    );
}

#[test]
fn an_ignored_folder_a_target_tracks_under_another_name_opens_no_share_a_pane_picks() {
    opens_no_share_under_another_name(
        TrackedIn::TheTarget,
        &[("switch", false, |repo| {
            worktree::switch_checkout(repo, "other", None)
        })],
    );
}

#[test]
fn a_tracked_file_named_as_the_null_device_refuses_nothing() {
    let bench = Bench::new();
    if !a_share_is_served(&bench) {
        return;
    }
    let repo = bench.repo("repo");
    installed_from_a_pane(&bench, &repo);
    fixture::run(&repo, &["config", "core.protectNTFS", "false"]);
    track_as_ready(&repo, "nul", TrackedIn::TheIndex);

    assert_eq!(list_status(&repo), Ok(()));
    assert_eq!(diff(&repo), Ok(()));
}
