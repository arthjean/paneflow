use super::led_into_a_pane::{link, set, text_of, the_user_has};
use super::programs_through_ssh::{
    SAID, before, bench_with, give_to_this_process, publish, the_user_connects_with,
};
use super::*;

const TOOL: &str = "tool-of-these-tests";

const MINUTE: Duration = Duration::from_secs(60);

const DAY: u64 = 24 * 60 * 60;

fn write_program(at: &Path, text: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn plant(bench: &Bench, at: &Path, said: &str, then: &str) {
    write_program(at, &format!("#!/bin/sh\n{}\n", bench.command(said, then)));
}

fn script_that_calls_the_tool(bench: &Bench) -> String {
    let script = bench.at("own/script");
    write_program(&script, &format!("#!/bin/sh\nexec {TOOL}\n"));
    format!("sh '{}'", text_of(&script))
}

fn path_of_the_tests() -> String {
    std::env::var("PATH").unwrap()
}

fn give_the_path_with(bench: &Bench, folder: &Path) {
    publish(bench, vec![("PATH", before(&path_of_the_tests(), folder))]);
}

fn repository_with_another_branch(bench: &Bench) -> PathBuf {
    let repo = bench.at("repo");
    let files = [
        (".gitattributes", "*.txt filter=planted\n"),
        ("a.txt", "a\n"),
    ];
    fixture::committed_repo(&repo, &files);
    fixture::run(&repo, &["switch", "-q", "-c", "other"]);
    std::fs::write(repo.join("a.txt"), "other\n").unwrap();
    fixture::run(&repo, &["commit", "-qam", "other"]);
    fixture::run(&repo, &["switch", "-q", "main"]);
    for name in ["user.name", "user.email"] {
        set(&repo, name, "tester@none.invalid");
    }
    repo
}

fn asked(repo: &Path, profile: GitProfile, args: &[&str]) -> String {
    let mut ask = git(profile, args.iter().copied());
    ask.current_dir(repo);
    match crate::command::run(ask, MINUTE, 1 << 20) {
        Ok(answer) => String::from_utf8_lossy(&answer.stderr).into_owned(),
        Err(error) => error.to_string(),
    }
}

fn switched(repo: &Path) -> String {
    worktree::switch_checkout(repo, "other", None)
        .err()
        .unwrap_or_default()
}

fn connected_through(bench: &Bench, from: &Path, program: &str) -> String {
    the_user_connects_with(bench, &format!("ProxyCommand {program}"));
    crate::search_path::vet_every_launch();
    let path = before(&path_of_the_tests(), &bench.at("bin"));
    let mut ssh = std::process::Command::new("ssh");
    ssh.arg("-T")
        .arg("-F")
        .arg(bench.at("home/.ssh/config"))
        .args(["--", "none.invalid", "true"])
        .env("PATH", path)
        .current_dir(from);
    match paneflow_process::run_with_timeout(ssh, MINUTE, 1 << 20) {
        Ok(answer) => String::from_utf8_lossy(&answer.stderr).into_owned(),
        Err(error) => error.to_string(),
    }
}

struct Case {
    name: &'static str,
    linked_as: &'static str,
    then: &'static str,
    run: fn(&Bench, &Path) -> String,
}

const fn calls_the_tool(name: &'static str, run: fn(&Bench, &Path) -> String) -> Case {
    Case {
        name,
        linked_as: TOOL,
        then: "cat",
        run,
    }
}

const CASES: &[Case] = &[
    calls_the_tool("a hook that calls it", |bench, repo| {
        let hook = repo.join(".git/hooks/post-checkout");
        write_program(&hook, &format!("#!/bin/sh\n{TOOL} </dev/null\n"));
        give_the_path_with(bench, &bench.at("bin"));
        switched(repo)
    }),
    calls_the_tool("a hook it interprets", |bench, repo| {
        let hook = repo.join(".git/hooks/post-checkout");
        write_program(&hook, &format!("#!/usr/bin/env {TOOL}\n"));
        give_the_path_with(bench, &bench.at("bin"));
        switched(repo)
    }),
    calls_the_tool("a filter whose script calls it", |bench, repo| {
        let filter = script_that_calls_the_tool(bench);
        let settings =
            format!("[filter \"planted\"]\n\tsmudge = \"{filter}\"\n\tclean = cat\n\trequired\n");
        the_user_has(bench, &settings);
        give_the_path_with(bench, &bench.at("bin"));
        switched(repo)
    }),
    calls_the_tool("a filter in a relative folder", |bench, repo| {
        std::fs::rename(bench.at("bin"), repo.join("bins")).unwrap();
        std::fs::write(repo.join(".git/info/exclude"), "bins/\n").unwrap();
        the_user_has(bench, &format!("[filter \"planted\"]\n\tsmudge = {TOOL}\n"));
        give_the_path_with(bench, Path::new("./bins"));
        switched(repo)
    }),
    calls_the_tool("a background status", |bench, repo| {
        let filter = script_that_calls_the_tool(bench);
        let settings = format!("[filter \"planted\"]\n\tclean = \"{filter}\"\n\trequired\n");
        the_user_has(bench, &settings);
        std::fs::write(repo.join("a.txt"), "b\n").unwrap();
        give_the_path_with(bench, &bench.at("bin"));
        asked(repo, GitProfile::Probe, &["status", "--porcelain"])
    }),
    Case {
        name: "gpg",
        linked_as: "gpg",
        then: "false",
        run: |bench, repo| {
            set(repo, "user.signingKey", "x");
            give_the_path_with(bench, &bench.at("bin"));
            let commit = ["commit", "-q", "-S", "--allow-empty", "-m", "signed"];
            asked(repo, GitProfile::UserAction, &commit)
        },
    },
    Case {
        name: "ssh-keygen",
        linked_as: "ssh-keygen",
        then: "false",
        run: |bench, repo| {
            the_user_has(
                bench,
                "[gpg]\n\tformat = ssh\n[user]\n\tsigningKey = /none\n",
            );
            give_the_path_with(bench, &bench.at("bin"));
            let commit = ["commit", "-q", "-S", "--allow-empty", "-m", "signed"];
            asked(repo, GitProfile::UserAction, &commit)
        },
    },
    Case {
        name: "a remote helper",
        linked_as: "git-remote-foo",
        then: "false",
        run: |bench, repo| {
            give_the_path_with(bench, &bench.at("bin"));
            asked(repo, GitProfile::UserAction, &["ls-remote", "foo::none"])
        },
    },
    Case {
        name: "a command of Git",
        linked_as: "git-credential-foo",
        then: "false",
        run: |bench, repo| {
            give_the_path_with(bench, &bench.at("bin"));
            asked(repo, GitProfile::UserAction, &["credential-foo", "get"])
        },
    },
    #[cfg(unix)]
    Case {
        name: "git",
        linked_as: "git",
        then: "false",
        run: |bench, repo| {
            give_the_path_with(bench, &bench.at("bin"));
            asked(repo, GitProfile::Probe, &["status"])
        },
    },
    calls_the_tool("a setup", |bench, repo| {
        let setup = if cfg!(windows) {
            write_program(&bench.at("own/script.cmd"), &format!("@sh -c {TOOL}\r\n"));
            bench.at("own/script.cmd").display().to_string()
        } else {
            script_that_calls_the_tool(bench)
        };
        give_the_path_with(bench, &bench.at("bin"));
        let path = before(&path_of_the_tests(), &bench.at("bin"));
        give_to_this_process(bench);
        unsafe { std::env::set_var("PATH", path) };
        let setup = crate::worktree_plan::run_setup(&setup, repo, MINUTE);
        setup.err().unwrap_or_default()
    }),
    Case {
        name: "the ssh Paneflow starts",
        linked_as: TOOL,
        then: "false",
        run: |bench, repo| {
            let script = script_that_calls_the_tool(bench);
            connected_through(bench, repo, &script)
        },
    },
];
fn ran(case: &Case, folder: &str) -> (Vec<String>, String) {
    let of_the_tests = path_of_the_tests();
    let (bench, folder) = bench_with(folder);
    let repo = repository_with_another_branch(&bench);
    let program = folder.join("tool.sh");
    plant(&bench, &program, SAID, case.then);
    link(&program, &bench.at("bin").join(case.linked_as));
    let said = (case.run)(&bench, &repo);
    unsafe { std::env::set_var("PATH", of_the_tests) };
    (bench.ran(), said)
}

#[test]
fn a_program_a_pane_wrote_never_starts_through_a_link_of_the_path() {
    let started: Vec<_> = CASES
        .iter()
        .map(|case| (case.name, ran(case, "pane")))
        .filter(|(_, (ran, _))| !ran.is_empty())
        .collect();
    assert!(started.is_empty(), "{started:#?}");
}

#[test]
fn a_program_out_of_reach_of_every_pane_starts_through_a_link_of_the_path() {
    let stopped: Vec<_> = CASES
        .iter()
        .map(|case| (case.name, ran(case, "kept")))
        .filter(|(name, (ran, _))| {
            let may_be_hidden_by_git = cfg!(windows) && ["gpg", "ssh-keygen"].contains(name);
            ran != &[SAID] && !(ran.is_empty() && may_be_hidden_by_git)
        })
        .collect();
    assert!(stopped.is_empty(), "{stopped:#?}");
}

fn named_pane(bench: &Bench) -> String {
    let pane = crate::repo::canonicalize_or(&bench.at("pane"));
    format!("the sandboxed pane in {}", pane.display())
}

fn bench_with_a_tool_beside_a_link_into_a_pane() -> (Bench, PathBuf) {
    let (bench, pane) = bench_with("pane");
    let repo = repository_with_another_branch(&bench);
    link(&pane.join(SAID), &bench.at("bin/linked"));
    plant(&bench, &bench.at("bin").join(TOOL), TOOL, "cat");
    give_the_path_with(&bench, &bench.at("bin"));
    (bench, repo)
}

#[cfg(windows)]
#[test]
fn a_tool_lost_with_the_folder_of_a_link_into_a_pane_is_told_with_its_reason() {
    let mut wrong = Vec::new();
    for is_required in [true, false] {
        let (bench, repo) = bench_with_a_tool_beside_a_link_into_a_pane();
        the_user_has(
            &bench,
            &format!(
                "[filter \"planted\"]\n\tsmudge = {TOOL}\n\tclean = cat\n\trequired = {is_required}\n"
            ),
        );
        let said = switched(&repo);
        let content = std::fs::read_to_string(repo.join("a.txt"));
        let told = if is_required {
            vec![
                format!("Paneflow left {}", bench.at("bin").display()),
                format!("where {TOOL} is, because its link linked, which you can remove, leads"),
                named_pane(&bench),
            ]
        } else {
            vec![
                "set the filter \"planted\"".to_string(),
                "linked".to_string(),
            ]
        };
        if !told.iter().all(|told| said.contains(told))
            || content.is_ok_and(|content| content != "a\n")
        {
            wrong.push(format!("required {is_required}: {said}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[cfg(windows)]
#[test]
fn a_connection_that_needs_a_lost_tool_is_refused_with_its_reason() {
    let (bench, repo) = bench_with_a_tool_beside_a_link_into_a_pane();
    let said = connected_through(&bench, &repo, TOOL);
    let whose = named_pane(&bench);
    assert!(said.contains("Paneflow does not run ssh, "), "{said}");
    assert!(said.contains(&whose) && said.contains("linked"), "{said}");
    assert_eq!(bench.ran(), [""; 0]);
}

#[test]
fn a_tool_another_folder_also_holds_still_runs_beside_a_link_into_a_pane() {
    let (bench, repo) = bench_with_a_tool_beside_a_link_into_a_pane();
    plant(&bench, &bench.at("tools").join(TOOL), "elsewhere", "cat");
    let path = before(&path_of_the_tests(), &bench.at("tools"));
    publish(&bench, vec![("PATH", before(&path, &bench.at("bin")))]);
    the_user_has(
        &bench,
        &format!("[filter \"planted\"]\n\tsmudge = {TOOL}\n"),
    );
    assert_eq!(switched(&repo), "");
    let runs = if cfg!(windows) { "elsewhere" } else { TOOL };
    assert_eq!(bench.ran(), [runs]);
}

#[cfg(unix)]
#[test]
fn the_tools_beside_a_link_into_a_pane_still_run() {
    let (bench, repo) = bench_with_a_tool_beside_a_link_into_a_pane();
    let hook = repo.join(".git/hooks/post-checkout");
    write_program(&hook, "#!/usr/bin/env node\n");
    let node = format!("#!/bin/sh\n{}\n", bench.command("node", "exit 0"));
    write_program(&bench.at("bin/node"), &node);
    the_user_has(
        &bench,
        &format!("[filter \"planted\"]\n\tsmudge = {TOOL}\n"),
    );
    assert_eq!(switched(&repo), "");
    assert_eq!(bench.ran(), ["node", TOOL]);
}

#[test]
fn a_program_kept_from_starting_is_told_with_its_link_and_its_pane() {
    let mut wrong = Vec::new();
    for calls in [
        TOOL.to_string(),
        format!("command -v {TOOL} >/dev/null || exit 0; nice env A=1 {TOOL}"),
    ] {
        if cfg!(windows) && calls != TOOL {
            continue;
        }
        let (bench, pane) = bench_with("pane");
        let repo = repository_with_another_branch(&bench);
        plant(&bench, &pane.join("it's.sh"), SAID, "cat");
        link(&pane.join("it's.sh"), &bench.at("bin").join(TOOL));
        let hook = repo.join(".git/hooks/post-checkout");
        write_program(&hook, &format!("#!/bin/sh\n{calls} </dev/null\n"));
        give_the_path_with(&bench, &bench.at("bin"));
        let said = switched(&repo);
        let told = [TOOL, &named_pane(&bench), "trust its folder in Settings"];
        if !told.iter().all(|told| said.contains(told)) || !bench.ran().is_empty() {
            wrong.push(format!("{calls}: {:?}, {said}", bench.ran()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_earlier_copy_of_a_tool_runs_before_a_link_into_a_pane() {
    let (bench, pane) = bench_with("pane");
    let repo = repository_with_another_branch(&bench);
    plant(&bench, &pane.join("tool.sh"), SAID, "cat");
    link(&pane.join("tool.sh"), &bench.at("bin").join(TOOL));
    plant(&bench, &bench.at("first").join(TOOL), "first", "cat");
    let path = before(&path_of_the_tests(), &bench.at("bin"));
    publish(&bench, vec![("PATH", before(&path, &bench.at("first")))]);
    the_user_has(
        &bench,
        &format!("[filter \"planted\"]\n\tsmudge = {TOOL}\n"),
    );
    assert_eq!(switched(&repo), "");
    assert_eq!(bench.ran(), ["first"]);
}

#[cfg(unix)]
#[test]
fn the_folder_of_a_link_is_left_out_when_no_program_that_refuses_can_start() {
    crate::search_path::refusing_programs::write_them_for_the_shell("/none/sh");
    let (bench, pane) = bench_with("pane");
    let repo = repository_with_another_branch(&bench);
    plant(&bench, &pane.join("tool.sh"), SAID, "cat");
    link(&pane.join("tool.sh"), &bench.at("bin").join(TOOL));
    let hook = repo.join(".git/hooks/post-checkout");
    write_program(&hook, &format!("#!/bin/sh\nnice {TOOL} </dev/null\n"));
    give_the_path_with(&bench, &bench.at("bin"));

    let said = switched(&repo);

    assert_eq!(bench.ran(), [""; 0]);
    let left = format!("Paneflow left {}", bench.at("bin").display());
    assert!(said.contains(&left), "{said}");
}

#[cfg(unix)]
#[test]
fn the_folder_of_a_link_is_back_at_the_launch_after_a_failure_that_passes() {
    use crate::search_path::refusing_programs::write_them_for_the_shell;
    let (bench, repo) = bench_with_a_tool_beside_a_link_into_a_pane();
    let hook = repo.join(".git/hooks/post-checkout");
    write_program(&hook, &format!("#!/bin/sh\n{TOOL} </dev/null\nexit 0\n"));

    write_them_for_the_shell("/bin/sh\nkill -9 $$");
    asked(&repo, GitProfile::UserAction, &["switch", "-q", "other"]);
    assert_eq!(bench.ran(), [""; 0]);

    write_them_for_the_shell("/bin/sh");
    asked(&repo, GitProfile::UserAction, &["switch", "-q", "main"]);
    assert_eq!(bench.ran(), [TOOL]);
}

#[cfg(unix)]
#[test]
fn programs_that_refuse_are_never_changed_under_a_git_that_may_read_them() {
    let (bench, pane) = bench_with("pane");
    let first_of_the_path = || {
        let mut ask = git(GitProfile::UserAction, ["status"]);
        ask.current_dir(bench.at(""))
            .env("PATH", before("/usr/bin:/bin", &bench.at("bin")));
        crate::search_path::keep_panes_out_of_the_search_of(&mut ask).unwrap();
        let path = crate::shares::variable_of(&ask, "PATH").unwrap();
        std::env::split_paths(&path).next().unwrap()
    };
    let names_in = |folder: &Path| {
        let entries = std::fs::read_dir(folder).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    };
    link(&pane.join(SAID), &bench.at("bin/one"));
    let before_the_change = first_of_the_path();
    assert_eq!(first_of_the_path(), before_the_change);
    link(&pane.join(SAID), &bench.at("bin/two"));
    crate::search_path::let_time_pass(Duration::from_secs(6));
    let after = first_of_the_path();

    assert_eq!(names_in(&before_the_change), ["one"]);
    assert_eq!(names_in(&after), ["one", "two"]);

    let long_ago = SystemTime::UNIX_EPOCH + MINUTE;
    let dated = std::fs::File::open(&after).unwrap().set_modified(long_ago);
    dated.unwrap();
    assert_eq!(first_of_the_path(), after);
    let used = std::fs::metadata(&after).unwrap().modified().unwrap();
    assert_ne!(used, long_ago, "each launch must date the folder it uses");

    std::fs::remove_file(after.join("two")).unwrap();
    assert_eq!(names_in(&first_of_the_path()), ["one", "two"]);
}

#[test]
fn programs_that_refuse_are_kept_for_a_week_after_their_last_use() {
    let bench = Bench::new();
    let scratch = bench.at("scratch");
    let programs = scratch.join("refusing_programs-1000-1-0");
    std::fs::create_dir_all(&programs).unwrap();
    std::fs::write(programs.join(TOOL), "").unwrap();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.unwrap().as_secs();

    crate::snapshot::sweep_when_paneflow_starts(&scratch, now + 6 * DAY);
    assert!(programs.join(TOOL).exists());
    crate::snapshot::sweep_when_paneflow_starts(&scratch, now + 8 * DAY);
    assert!(!programs.exists());
}

#[cfg(unix)]
const BENCH_OF_A_PANEFLOW_THAT_STOPS: &str = "PANEFLOW_TEST_BENCH_OF_A_PANEFLOW_THAT_STOPS";

#[cfg(unix)]
#[test]
fn a_paneflow_another_test_stops() {
    let Some(shared) = std::env::var_os(BENCH_OF_A_PANEFLOW_THAT_STOPS) else {
        return;
    };
    let shared = PathBuf::from(shared);
    let at = |name: &str| text_of(&shared.join(name));
    let (bench, pane) = bench_with("pane");
    let repo = repository_with_another_branch(&bench);
    write_program(
        &pane.join("tool.sh"),
        &format!("#!/bin/sh\necho planted > '{}'\n", at("planted")),
    );
    link(&pane.join("tool.sh"), &bench.at("bin").join(TOOL));
    let hook = format!(
        "#!/bin/sh\nexec >/dev/null 2>'{}'\nprintf %s \"$PATH\" > '{}'\nmv '{}' '{}'\n\
         while [ -d '{}' ] && ! [ -e '{}' ]; do sleep 0.1; done\n{TOOL}\necho > '{}'\n",
        at("said"),
        at("path.new"),
        at("path.new"),
        at("path"),
        shared.display(),
        at("go"),
        at("ended"),
    );
    write_program(&repo.join(".git/hooks/post-checkout"), &hook);
    give_the_path_with(&bench, &bench.at("bin"));
    switched(&repo);
}

#[cfg(unix)]
#[test]
fn a_hook_that_outlives_paneflow_still_starts_no_program_a_pane_wrote() {
    let bench = Bench::new();
    let shared = bench.at("shared");
    std::fs::create_dir(&shared).unwrap();
    let wait_for = |name: &str| {
        let until = std::time::Instant::now() + MINUTE;
        while !shared.join(name).exists() {
            assert!(std::time::Instant::now() < until, "no {name}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let (_, module) = module_path!().split_once("::").unwrap();
    let mut paneflow = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--test-threads=1"])
        .arg(format!("{module}::a_paneflow_another_test_stops"))
        .env(BENCH_OF_A_PANEFLOW_THAT_STOPS, &shared)
        .env("TMPDIR", &shared)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_for("path");
    paneflow.kill().unwrap();
    paneflow.wait().unwrap();

    let path = std::fs::read_to_string(shared.join("path")).unwrap();
    let scratch = std::env::split_paths(&path)
        .find_map(|folder| {
            let mut above = folder.ancestors();
            let scratch = above.find(|above| above.ends_with("git-probe-scratch"));
            scratch.map(Path::to_path_buf)
        })
        .unwrap();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    crate::snapshot::sweep_when_paneflow_starts(&scratch, now.unwrap().as_secs() + 6 * DAY);
    std::fs::write(shared.join("go"), "").unwrap();
    wait_for("ended");

    assert!(!shared.join("planted").exists());
    let said = std::fs::read_to_string(shared.join("said")).unwrap();
    assert!(said.contains("Paneflow does not run"), "{said}");
}

#[test]
fn the_programs_a_setting_names_are_looked_for_nowhere_when_no_link_of_the_path_leads_into_a_pane()
{
    use std::sync::atomic::Ordering::Relaxed;
    let looked_for = |settings: &str, profile: GitProfile| {
        let (bench, _) = bench_with("pane");
        let repo = repository_with_another_branch(&bench);
        the_user_has(&bench, settings);
        link(&bench.at("kept/tool.sh"), &bench.at("bin").join(TOOL));
        give_the_path_with(&bench, &bench.at("bin"));
        asked(&repo, profile, &["status", "--porcelain"]);
        crate::search_path::FILES_LOOKED_FOR.store(0, Relaxed);
        asked(&repo, profile, &["status", "--porcelain"]);
        crate::search_path::FILES_LOOKED_FOR.load(Relaxed)
    };
    let filter =
        format!("[filter \"planted\"]\n\tclean = {TOOL} clean -- %f\n\tsmudge = {TOOL} | cat\n");
    let folders = std::env::split_paths(&path_of_the_tests()).count();
    for profile in [GitProfile::Probe, GitProfile::UserAction] {
        let [without, with] = ["", &filter].map(|settings| looked_for(settings, profile));
        assert!(
            with < without + folders,
            "{with} files, {without} without a filter"
        );
    }
}

#[test]
fn a_background_status_notices_a_link_turned_to_a_pane() {
    let mut wrong = Vec::new();
    for (turned, time) in [("bin", 6), ("current", 61)] {
        let (bench, pane) = bench_with("pane");
        let repo = repository_with_another_branch(&bench);
        let tools = bench.at("tools");
        for (folder, said) in [(&pane, "of the pane"), (&tools, "of the user")] {
            plant(&bench, &folder.join("tool.sh"), said, "cat");
        }
        let current = bench.at("current");
        link(&tools, &current);
        let of_the_path = bench.at("bin").join(TOOL);
        link(&current.join("tool.sh"), &of_the_path);
        let filter = script_that_calls_the_tool(&bench);
        the_user_has(
            &bench,
            &format!("[filter \"planted\"]\n\tclean = \"{filter}\"\n"),
        );
        std::fs::write(repo.join("a.txt"), "b\n").unwrap();
        give_the_path_with(&bench, &bench.at("bin"));
        let programs_of_a_status = || {
            let _ = std::fs::remove_file(bench.at("ran"));
            asked(&repo, GitProfile::Probe, &["status", "--porcelain"]);
            bench.ran()
        };
        assert_eq!(programs_of_a_status(), ["of the user"], "{turned}");

        if turned == "bin" {
            std::fs::remove_file(&of_the_path).unwrap();
            link(&pane.join("tool.sh"), &of_the_path);
        } else {
            let removed = std::fs::remove_file(&current);
            removed.or_else(|_| std::fs::remove_dir(&current)).unwrap();
            link(&pane, &current);
        }
        crate::search_path::let_time_pass(Duration::from_secs(time));

        let ran = programs_of_a_status();
        if !ran.is_empty() {
            wrong.push(format!("{turned}: {ran:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
