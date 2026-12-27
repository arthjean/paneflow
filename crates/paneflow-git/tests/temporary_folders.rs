#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RUNS: &str = "paneflow-tests";

fn start_a_run(temporary: &Path, variables: &Path) -> Command {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/give-test-run-its-temporary-folder.ps1");
    let mut command = Command::new("pwsh");
    command
        .args(["-NoProfile", "-File"])
        .arg(script)
        .env("TMP", temporary)
        .env("TEMP", temporary)
        .env("NEXTEST_ENV", variables)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn give_a_run_its_folder(temporary: &Path) -> PathBuf {
    let variables = temporary.join("variables");
    let output = start_a_run(temporary, &variables).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let variables = std::fs::read_to_string(variables).unwrap();
    let named = |name: &str| {
        variables
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("no {name} in {variables}"))
    };
    assert_eq!(named("TMP="), named("TEMP="));
    assert!(named("PANEFLOW_HOME=").starts_with(named("TMP=")));
    named("TMP=")
}

#[test]
fn a_run_deletes_what_ended_runs_left_and_keeps_what_running_ones_use() {
    let temporary = tempfile::tempdir().unwrap();
    let runs = temporary.path().join(RUNS);
    let ended = runs.join(format!("{}-1", std::process::id()));
    let unrelated = runs.join("notes");
    let outside = temporary.path().join("outside");
    for folder in [&ended.join(".tmpabcdef"), &unrelated, &outside] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("kept.txt"), "content").unwrap();
    }
    paneflow_home::links::link_directory(&outside, &ended.join("link")).unwrap();

    let first = give_a_run_its_folder(temporary.path());
    std::fs::write(first.join("in-use.txt"), "content").unwrap();
    let second = give_a_run_its_folder(temporary.path());

    assert!(!ended.exists(), "an ended run keeps its folder");
    assert_eq!(first, second, "this process is the run of both calls");
    assert!(first.starts_with(&runs), "{}", first.display());
    assert!(first.join("in-use.txt").exists());
    assert!(unrelated.join("kept.txt").exists());
    assert!(outside.join("kept.txt").exists());
}

#[test]
fn runs_started_together_can_delete_the_same_ended_runs() {
    let temporary = tempfile::tempdir().unwrap();
    let runs = temporary.path().join(RUNS);
    for (run, test) in (0..20).flat_map(|run| (0..6).map(move |test| (run, test))) {
        let folder = runs.join(format!("{}-{run}", std::process::id()));
        let folder = folder.join(format!(".tmp{test}")).join("home");
        std::fs::create_dir_all(&folder).unwrap();
        for file in 0..6 {
            std::fs::write(folder.join(file.to_string()), "content").unwrap();
        }
    }

    let started: Vec<_> = ["first", "second", "third"]
        .map(|run| {
            start_a_run(temporary.path(), &temporary.path().join(run))
                .spawn()
                .unwrap()
        })
        .into();
    for run in started {
        let output = run.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn tests_under_nextest_leave_their_files_in_the_folder_of_their_run() {
    if std::env::var_os("NEXTEST_RUN_ID").is_none() {
        return;
    }
    let made = tempfile::tempdir().unwrap();
    let run = made.path().parent().unwrap();
    assert_eq!(
        run.parent().and_then(Path::file_name),
        Some(RUNS.as_ref()),
        "{} outlives the run",
        made.path().display()
    );
    let home = paneflow_home::paneflow_home().unwrap();
    assert!(
        home.starts_with(run),
        "{} is not the run's own home",
        home.display()
    );
}
