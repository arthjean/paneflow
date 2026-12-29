use super::led_into_a_pane::{link, text_of, the_user_has};
use super::*;

fn use_path(bench: &Bench, first: &str) {
    use_path_before(bench, first, &std::env::var("PATH").unwrap());
}

fn use_path_before(bench: &Bench, first: &str, path: &str) {
    let separator = if cfg!(windows) { ';' } else { ':' };
    let settings = [
        ("PATH", format!("{first}{separator}{path}")),
        ("HOME", text_of(&bench.at("home"))),
        ("GIT_CONFIG_GLOBAL", text_of(&bench.at("user.config"))),
    ];
    let settings = settings.map(|(name, value)| (name.to_string(), value));
    crate::directory_env::publish(vec![(bench.at(""), settings.to_vec())]);
}

pub(super) fn plant_program(bench: &Bench, program: &Path, then: &str) {
    let name = program.file_name().unwrap().to_str().unwrap();
    plant_program_that_says(bench, program, name, then);
}

fn plant_program_that_says(bench: &Bench, program: &Path, said: &str, then: &str) {
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    let script = format!("#!/bin/sh\n{}\n", bench.command(said, then));
    std::fs::write(program, script).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

struct Entry {
    said: &'static str,
    written: fn(&Bench) -> String,
}

const ENTRIES_OF_A_PANE: &[Entry] = &[
    Entry {
        said: "relative",
        written: |_| "./tools".to_string(),
    },
    Entry {
        said: "relative and climbing",
        written: |_| "../repo/tools".to_string(),
    },
    Entry {
        said: "the current folder",
        written: |_| ".".to_string(),
    },
    Entry {
        said: "whole",
        written: |bench| bench.at("repo/tools").display().to_string(),
    },
    Entry {
        said: "a link",
        written: |bench| bench.at("linked").display().to_string(),
    },
    #[cfg(unix)]
    Entry {
        said: "empty",
        written: |_| String::new(),
    },
];

struct GitInstalled {
    said: &'static str,
    folders: Vec<PathBuf>,
    msystem: Option<String>,
    puts_its_own_programs_first: bool,
}

#[cfg(unix)]
fn every_way_git_is_installed() -> Vec<GitInstalled> {
    vec![GitInstalled {
        said: "the Git of the system",
        folders: Vec::new(),
        msystem: None,
        puts_its_own_programs_first: false,
    }]
}

#[cfg(windows)]
fn every_way_git_is_installed() -> Vec<GitInstalled> {
    let system = system_of_the_git_installed();
    let root = system.parent().unwrap();
    let name = system.file_name().unwrap().to_str().unwrap();
    let from_windows = |said, folder: PathBuf| GitInstalled {
        said,
        folders: vec![folder],
        msystem: None,
        puts_its_own_programs_first: true,
    };
    vec![
        from_windows("cmd", root.join("cmd")),
        from_windows("bin", root.join("bin")),
        from_windows("the real Git", system.join("bin")),
        GitInstalled {
            said: "the real Git from Git Bash",
            folders: vec![system.join("bin"), root.join("usr").join("bin")],
            msystem: Some(name.to_uppercase()),
            puts_its_own_programs_first: false,
        },
    ]
}

const SHIPPED_WITH_GIT_FOR_WINDOWS: &str = "cat";

const ONLY_IN_THE_PATH: &str = "git-crypt";

fn switched_with_the_first_in_the_path(
    bench: &Bench,
    branch: &str,
    entry: &Entry,
    git: &GitInstalled,
) -> Vec<String> {
    match &git.msystem {
        Some(msystem) => unsafe { std::env::set_var("MSYSTEM", msystem) },
        None => unsafe { std::env::remove_var("MSYSTEM") },
    }
    let of_the_tests = std::env::var_os("PATH").unwrap();
    let folders = std::iter::once(bench.at("tools-of-the-user"))
        .chain(git.folders.iter().cloned())
        .chain(std::env::split_paths(&of_the_tests));
    let path = std::env::join_paths(folders).unwrap();
    use_path_before(bench, &(entry.written)(bench), path.to_str().unwrap());
    let _ = std::fs::remove_file(bench.at("ran"));
    let repo = bench.at("repo");
    worktree::switch_checkout(&repo, branch, None).unwrap();
    let content = std::fs::read_to_string(repo.join("a.txt")).unwrap();
    let expected = if branch == "main" { "a\n" } else { "other\n" };
    assert_eq!(content, expected, "{}, {}", git.said, entry.said);
    bench.ran()
}

#[test]
fn git_finds_no_program_a_pane_wrote_through_the_path_of_the_user() {
    let installed = every_way_git_is_installed();
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let programs = [SHIPPED_WITH_GIT_FOR_WINDOWS, ONLY_IN_THE_PATH];
    for (folder, whose) in [
        ("repo", "of the pane"),
        ("repo/tools", "of the pane"),
        ("tools-of-the-user", "of the user"),
    ] {
        for program in programs {
            let planted = bench.at(folder).join(program);
            plant_program_that_says(&bench, &planted, whose, "cd / && exec tr x x");
        }
    }
    link(&bench.at("repo/tools"), &bench.at("linked"));
    let mut branches = ["other", "main"].into_iter().cycle();
    let mut wrong = Vec::new();
    for listed in [false, true] {
        if listed {
            bench.give_to_a_sandbox(&repo);
        }
        for program in programs {
            the_user_has(
                &bench,
                &format!("[filter \"planted\"]\n\tsmudge = {program}\n\tclean = {program}\n"),
            );
            for git in &installed {
                let is_hidden_by_git =
                    git.puts_its_own_programs_first && program == SHIPPED_WITH_GIT_FOR_WINDOWS;
                let expected: &[&str] = match (is_hidden_by_git, listed) {
                    (true, _) => &[],
                    (false, false) => &["of the pane"],
                    (false, true) => &["of the user"],
                };
                for entry in ENTRIES_OF_A_PANE {
                    let branch = branches.next().unwrap();
                    let ran = switched_with_the_first_in_the_path(&bench, branch, entry, git);
                    if ran != expected {
                        wrong.push(format!(
                            "{}, {}, {program}, listed {listed}: {ran:?} instead of {expected:?}",
                            git.said, entry.said
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_hook_finds_the_programs_of_its_own_repository_beside_a_pane() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    plant_program(&bench, &repo.join("node_modules/.bin/check"), ":");
    link(&pane, &repo.join("node_modules/library"));
    let hook = repo.join(".git/hooks/post-checkout");
    plant_program(&bench, &hook, "check");
    use_path(&bench, "./node_modules/.bin");
    bench.give_to_a_sandbox(&pane);

    worktree::switch_checkout(&repo, "other", None).unwrap();

    assert_eq!(bench.ran(), ["check", "post-checkout"]);
}

#[cfg(windows)]
#[test]
fn paneflow_starts_no_git_a_pane_wrote_where_paneflow_was_started() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    std::fs::create_dir(repo.join("tools")).unwrap();
    let other_program = r"C:\Windows\System32\hostname.exe";
    std::fs::copy(other_program, repo.join("tools/git.exe")).unwrap();
    std::fs::write(repo.join(".git/info/exclude"), "tools/\n").unwrap();
    let outside = bench.repo("outside");
    bench.give_to_a_sandbox(&repo);
    std::env::set_current_dir(&repo).unwrap();
    let whole = repo.join("tools").display().to_string();

    for first in ["./tools", "tools", &whole] {
        use_path(&bench, first);
        for repo in [&repo, &outside] {
            assert_eq!(worktree::is_clean(repo), Ok(true), "{first}");
            for branch in ["other", "main"] {
                worktree::switch_checkout(repo, branch, None).unwrap();
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn a_program_only_a_pane_provides_is_not_found() {
    let bench = Bench::new();
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    let program = pane.join("only-in-the-pane.exe");
    std::fs::copy(r"C:\Windows\System32\hostname.exe", program).unwrap();
    let answer = |path: &Path| {
        let mut command = std::process::Command::new("only-in-the-pane");
        command.current_dir(bench.at("")).env("PATH", path);
        let _kept = crate::command::keep_panes_out_of_the_settings_of(&mut command)?;
        paneflow_process::run_with_timeout(command, Duration::from_secs(60), 1 << 20)
            .map_err(|error| error.to_string())
    };

    assert!(answer(&pane).is_ok());
    bench.give_to_a_sandbox(&pane);
    unsafe { std::env::set_var("PATH", &pane) };

    for path in [&pane, &bench.at("home")] {
        let error = answer(path).unwrap_err();
        let why = "Paneflow does not run only-in-the-pane from ";
        assert!(error.starts_with(why), "{error}");
        let whose = format!("the sandboxed pane in {} can write", pane.display());
        assert!(error.contains(&whose), "{error}");
        assert!(
            error.contains("trust its folder in Settings, Worktrees"),
            "{error}"
        );
        assert!(!error.contains("Git for Windows"), "{error}");
    }
}

#[test]
fn a_path_whose_every_folder_is_left_out_is_not_left_empty() {
    let bench = Bench::new();
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    bench.give_to_a_sandbox(&pane);
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.env("PATH", &pane);

    crate::search_path::keep_panes_out_of_the_path_of(&mut command, Some(&pane)).unwrap();

    let path = crate::shares::variable_of(&command, "PATH").unwrap();
    assert_eq!(Path::new(&path), crate::command::no_hooks_path());
}

#[cfg(windows)]
#[test]
fn git_for_windows_brings_no_folder_of_a_pane_back_into_the_path() {
    let path = std::env::var("PATH").unwrap();
    let programs = fixture::run(Bench::new().home().as_path(), &["--exec-path"]);
    let own = Path::new(programs.trim()).ancestors().nth(2).unwrap();
    unsafe { std::env::remove_var("MSYSTEM") };
    let mut wrong = Vec::new();
    for pane in ["home/bin", "home"] {
        for git in [own.join("bin"), own.parent().unwrap().join("cmd")] {
            for listed in [false, true] {
                for (program, first) in
                    [("zzcat", None), ("zzcat", Some("home/bin")), ("cat", None)]
                {
                    let case = format!("{pane}, {}, {first:?}, {program}", git.display());
                    let bench = Bench::new();
                    let repo = bench.repo("repo");
                    let planted = bench.at("home/bin").join(program);
                    plant_program(&bench, &planted, "cd / && exec tr x x");
                    the_user_has(
                        &bench,
                        &format!("[filter \"planted\"]\n\tsmudge = {program}\n\trequired\n"),
                    );
                    let hook = repo.join(".git/hooks/post-checkout");
                    let said = bench.at("home-of-the-hook");
                    let told = format!("printf %s \"$HOME\" > '{}'", text_of(&said));
                    plant_program(&bench, &hook, &told);
                    let git = git.display().to_string();
                    let first = first.map(|folder| text_of(&bench.at(folder)) + ";");
                    use_path_before(&bench, &(first.unwrap_or_default() + &git), &path);
                    if listed {
                        bench.give_to_a_sandbox(&bench.at(pane));
                    }
                    let switched = worktree::switch_checkout(&repo, "other", None);
                    let ran = bench.ran().contains(&program.to_string());
                    if !listed && program == "zzcat" && !ran {
                        wrong.push(format!("{case}: the program of the user did not run"));
                    }
                    if listed && ran {
                        wrong.push(format!("{case}: the program of the pane ran"));
                    }
                    if listed && program == "zzcat" {
                        let error = switched.err().unwrap_or_default();
                        let folder = bench.at("home").join("bin").display().to_string();
                        if !error.contains("Paneflow left ") || !error.contains(&folder) {
                            wrong.push(format!("{case}: {error}"));
                        }
                    } else if switched.is_err() {
                        wrong.push(format!("{case}: {switched:?}"));
                    } else if !listed || pane == "home/bin" {
                        let home = std::fs::read_to_string(&said).unwrap_or_default();
                        let is_home = Path::new(&home).ends_with("home");
                        if !is_home {
                            wrong.push(format!("{case}: HOME is {home:?}, {:?}", bench.ran()));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[cfg(windows)]
fn system_of_the_git_installed() -> PathBuf {
    let programs = fixture::run(Bench::new().home().as_path(), &["--exec-path"]);
    let system = Path::new(programs.trim()).ancestors().nth(2).unwrap();
    system.to_path_buf()
}

#[cfg(windows)]
const WHAT_TO_DO_ABOUT_A_GIT: &str = "Close that pane, then trust its folder in Settings, \
     Worktrees. Or install Git for Windows, put it in your PATH, then restart Paneflow";

#[cfg(windows)]
#[test]
fn a_git_paneflow_does_not_know_runs_no_program_of_a_pane() {
    let system = system_of_the_git_installed();
    let root = system.parent().unwrap();
    let name = system.file_name().unwrap();
    unsafe { std::env::remove_var("MSYSTEM") };
    let mut wrong = Vec::new();
    for layout in ["no shell of its own", "another folder", "a shim"] {
        for program in ["zzcat", "cat"] {
            for listed in [false, true] {
                let case = format!("{layout}, {program}");
                let bench = Bench::new();
                let repo = bench.repo("repo");
                let planted = bench.at("home/bin").join(program);
                plant_program(&bench, &planted, "cd / && exec tr x x");
                the_user_has(
                    &bench,
                    &format!("[filter \"planted\"]\n\tsmudge = {program}\n\trequired\n"),
                );
                let folder = bench.at("git/cmd");
                match layout {
                    "another folder" => link(&system.join("bin"), &folder),
                    _ => {
                        std::fs::create_dir_all(&folder).unwrap();
                        std::fs::copy(root.join("cmd/git.exe"), folder.join("git.exe")).unwrap();
                        link(&system, &bench.at("git").join(name));
                    }
                }
                if layout == "a shim" {
                    std::fs::write(folder.join("git.shim"), "path = git.exe\n").unwrap();
                }
                let shell = root.join("usr/bin");
                let path = std::env::join_paths([
                    folder.as_path(),
                    Path::new(r"C:\Windows\System32"),
                    &shell,
                ]);
                let of_the_tests = std::env::var_os("PATH").unwrap();
                unsafe { std::env::set_var("PATH", path.unwrap()) };
                use_path_before(
                    &bench,
                    &folder.display().to_string(),
                    &std::env::var("PATH").unwrap(),
                );
                if listed {
                    bench.give_to_a_sandbox(&bench.at("home/bin"));
                }
                let switched = worktree::switch_checkout(&repo, "other", None);
                unsafe { std::env::set_var("PATH", of_the_tests) };
                let ran = bench.ran().contains(&program.to_string());
                if !listed && !ran && program == "zzcat" {
                    wrong.push(format!(
                        "{case}: this Git did not run the filter: {switched:?}"
                    ));
                }
                if listed && ran {
                    wrong.push(format!("{case}: the program of the pane ran"));
                }
                let error = switched.err().unwrap_or_default();
                let whose = format!("the sandboxed pane in {}", bench.at("home/bin").display());
                let told = [
                    "Paneflow does not run git from",
                    &whose.replace('/', "\\"),
                    WHAT_TO_DO_ABOUT_A_GIT,
                ];
                if listed && !told.iter().all(|told| error.contains(told)) {
                    wrong.push(format!("{case}: {error}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[cfg(windows)]
#[test]
fn a_git_reached_through_a_shim_or_a_link_still_runs_beside_a_pane() {
    let launcher = system_of_the_git_installed().parent().unwrap().join("cmd");
    let bench = Bench::new();
    let shims = bench.at("shims");
    std::fs::create_dir_all(&shims).unwrap();
    std::fs::copy(launcher.join("git.exe"), shims.join("git.exe")).unwrap();
    let shim = format!("path = \"{}\"\n", launcher.join("git.exe").display());
    std::fs::write(shims.join("git.shim"), shim).unwrap();
    link(&launcher.join("git.exe"), &bench.at("links/git.exe"));
    let repo = bench.repo("repo");
    std::fs::create_dir_all(bench.at("home/bin")).unwrap();

    bench.give_to_a_sandbox(&bench.at("home/bin"));

    for folder in [shims, bench.at("links")] {
        let system_folder = PathBuf::from(r"C:\Windows\System32");
        let path = std::env::join_paths([&folder, &system_folder]).unwrap();
        unsafe { std::env::set_var("PATH", &path) };
        use_path_before(
            &bench,
            &folder.display().to_string(),
            path.to_str().unwrap(),
        );
        for branch in ["other", "main"] {
            worktree::switch_checkout(&repo, branch, None).unwrap();
        }
    }
}

#[cfg(windows)]
#[test]
fn a_launcher_never_starts_the_git_a_pane_wrote() {
    let system = system_of_the_git_installed();
    let launcher = system.parent().unwrap().join("cmd");
    let name = system.file_name().unwrap();
    let mut wrong = Vec::new();
    for layout in ["its folder", "a link", "a shim"] {
        for next in [None, Some(&launcher)] {
            for listed in [false, true] {
                let case = format!("{layout}, then {next:?}");
                let bench = Bench::new();
                let pane = match layout {
                    "its folder" => bench.at("git").join(name),
                    _ => bench.at("pane").join(name),
                };
                std::fs::create_dir_all(pane.join("bin")).unwrap();
                let other_program = r"C:\Windows\System32\tar.exe";
                std::fs::copy(other_program, pane.join("bin/git.exe")).unwrap();
                let folder = bench.at("git/cmd");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::copy(launcher.join("git.exe"), folder.join("git.exe")).unwrap();
                match layout {
                    "a link" => link(&pane, &bench.at("git").join(name)),
                    "a shim" => {
                        std::fs::write(
                            folder.join("git.shim"),
                            format!("path = \"{}\"\n", pane.join("bin/git.exe").display()),
                        )
                        .unwrap();
                        link(&pane, &bench.at("git").join(name));
                    }
                    _ => {}
                }
                if listed {
                    bench.give_to_a_sandbox(&pane);
                }
                let system_folder = PathBuf::from(r"C:\Windows\System32");
                let folders = [Some(&folder), next, Some(&system_folder)];
                let path = std::env::join_paths(folders.into_iter().flatten()).unwrap();
                let of_the_tests = std::env::var_os("PATH").unwrap();
                unsafe { std::env::set_var("PATH", &path) };
                let profile = crate::command::GitProfile::UserAction;
                let mut command = crate::command::git(profile, ["--version"]);
                command.current_dir(bench.at(""));
                let mut other = std::process::Command::new("cmd");
                other
                    .args(["/C", "git", "--version"])
                    .current_dir(bench.at(""));
                let _left_out =
                    crate::search_path::keep_panes_out_of_the_search_of(&mut other).unwrap();
                let of_another =
                    paneflow_process::run_with_timeout(other, Duration::from_secs(60), 1 << 20)
                        .map(|output| String::from_utf8(output.stdout).unwrap())
                        .unwrap();
                let answer = crate::command::keep_panes_out_of_the_settings_of(&mut command)
                    .and_then(|_kept| {
                        let limit = Duration::from_secs(60);
                        paneflow_process::run_with_timeout(command, limit, 1 << 20)
                            .map_err(|error| error.to_string())
                    });
                unsafe { std::env::set_var("PATH", of_the_tests) };
                let answer = answer.map(|output| String::from_utf8(output.stdout).unwrap());
                let is_right = match (&answer, listed, next) {
                    (Ok(said), false, _) => said.starts_with("bsdtar"),
                    (Ok(said), true, Some(_)) => said.starts_with("git version"),
                    (Err(why), true, None) => {
                        let whose = format!("the sandboxed pane in {}", pane.display());
                        why.contains("Paneflow does not run git from")
                            && why.replace('/', "\\").contains(&whose.replace('/', "\\"))
                            && why.contains(WHAT_TO_DO_ABOUT_A_GIT)
                    }
                    _ => false,
                };
                let is_right_for_another = match (listed, next) {
                    (false, _) => of_another.starts_with("bsdtar"),
                    (true, Some(_)) => of_another.starts_with("git version"),
                    (true, None) => of_another.is_empty(),
                };
                if !is_right || !is_right_for_another {
                    wrong.push(format!(
                        "{case}, listed {listed}: {answer:?}, {of_another:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_program_paneflow_starts_by_name_anywhere_never_comes_from_a_pane() {
    let bench = Bench::new();
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    let name = if cfg!(windows) {
        "planted.exe"
    } else {
        "planted"
    };
    std::fs::copy(std::env::current_exe().unwrap(), pane.join(name)).unwrap();
    bench.give_to_a_sandbox(&pane);
    crate::search_path::vet_every_launch();
    let mut path = vec![pane.clone()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    unsafe { std::env::set_var("PATH", std::env::join_paths(path).unwrap()) };

    for program in [PathBuf::from("planted"), pane.join(name)] {
        let mut detached = std::process::Command::new(&program);
        let mut errors = vec![paneflow_process::spawn_detached(&mut detached).unwrap_err()];
        for launch in [
            paneflow_process::Launch::without_network_shares(std::process::Command::new(&program)),
            std::process::Command::new(&program).into(),
        ] {
            match paneflow_process::run_with_timeout(launch, Duration::from_secs(60), 1 << 20) {
                Err(ProcError::Spawn(error)) => errors.push(error),
                _ => panic!("{} ran", program.display()),
            }
        }
        for error in errors {
            assert!(
                error.to_string().contains("Paneflow does not run"),
                "{error}"
            );
        }
    }
}

#[test]
fn a_setup_whose_tool_is_left_out_of_the_path_says_so() {
    let bench = Bench::new();
    let pane = bench.at("pane");
    let name = if cfg!(windows) {
        "tool-of-the-user.exe"
    } else {
        "tool-of-the-user"
    };
    plant_program(&bench, &pane.join(name), ":");
    bench.give_to_a_sandbox(&pane);
    let separator = if cfg!(windows) { ';' } else { ':' };
    let path = std::env::var("PATH").unwrap();
    let path = format!("{}{separator}{path}", pane.display());
    unsafe { std::env::set_var("PATH", path) };

    let error =
        crate::worktree_plan::run_setup("tool-of-the-user", &bench.at(""), Duration::from_secs(60));

    let error = error.unwrap_err();
    assert!(error.contains("Paneflow left "), "{error}");
    assert_eq!(bench.ran(), [""; 0]);
}

#[test]
fn a_background_status_follows_the_links_of_the_path_only_once() {
    let paths_followed = |links: usize| {
        let bench = Bench::new();
        let repo = bench.at("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        std::fs::create_dir(bench.at("pane")).unwrap();
        bench.give_to_a_sandbox(&bench.at("pane"));
        let program = bench.at("tools/a.sh");
        plant_program(&bench, &program, "cat");
        std::fs::create_dir(bench.at("bin")).unwrap();
        for at in 0..links {
            link(&program, &bench.at("bin").join(format!("unrelated-{at}")));
        }
        the_user_has(&bench, "[filter \"a\"]\n\tclean = tool-of-these-tests\n");
        use_path(&bench, &text_of(&bench.at("bin")));
        let counter = crate::counters::paths_followed();
        let followed_by_a_status = || {
            let before = crate::counters::counted_on_this_thread(counter);
            let mut ask = git(GitProfile::Probe, ["status", "--porcelain"]);
            ask.current_dir(&repo);
            let asked = crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
            assert!(asked.status.success());
            crate::counters::counted_on_this_thread(counter) - before
        };
        followed_by_a_status();
        crate::search_path::let_time_pass(Duration::from_secs(6));
        followed_by_a_status()
    };
    let [none, many] = [0, 40].map(paths_followed);
    assert!(none > 0);
    assert_eq!(many, none);
}
