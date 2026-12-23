use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::{child_test, run_with_timeout, Launch, ProcError};

const GIVEN: &str = "PANEFLOW_PROCESS_TEST_PROGRAM";

const ROUNDS: u64 = 60;

fn fixture(test: &str, given: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", test])
        .env(GIVEN, given)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[test]
#[ignore = "ends its own process for the test of a token that stays on"]
fn fixture_whose_thread_cannot_take_the_token_off() {
    super::refuse_on_this_thread().unwrap();
    super::allow_again_by(|| false);
    std::fs::write(std::env::var_os(GIVEN).unwrap(), "went on").unwrap();
}

#[test]
fn a_thread_that_cannot_take_the_token_off_does_no_other_work() {
    let went_on = std::env::temp_dir().join(format!("paneflow-went-on-{}", std::process::id()));
    let ended = fixture(
        child_test::name(fixture_whose_thread_cannot_take_the_token_off),
        &went_on,
    )
    .status()
    .unwrap();

    assert!(!ended.success());
    assert!(!went_on.exists());
}

fn answer_of(program: &str, args: &[&str], stdin: Option<&str>) -> String {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(std::env::temp_dir())
        .env("PANEFLOW_GIVEN", "caf\u{e9} = \"x\"")
        .env_remove("OS");
    let launch = Launch::without_network_shares(command);
    let deadline = Duration::from_secs(30);
    let output = match stdin {
        Some(text) => {
            crate::run_with_timeout_feeding_stdin_keeping_stdout_head(
                launch,
                text.as_bytes().to_vec(),
                deadline,
                1 << 20,
            )
            .unwrap()
            .0
        }
        None => run_with_timeout(launch, deadline, 1 << 20).unwrap(),
    };
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_program_without_shares_gets_its_arguments_folder_environment_and_input() {
    let hard_arguments = [
        "plain",
        "",
        "two words",
        r#"a "quoted" one"#,
        r"ends with \",
        r#"both \\" of them"#,
    ];
    let mut wanted = vec!["-c", r#"for a in "$@"; do printf '<%s>' "$a"; done"#, "sh"];
    wanted.extend(hard_arguments);
    let git = PathBuf::from(answer_of("git", &["--exec-path"], None).trim());
    let sh = git.ancestors().nth(3).unwrap().join("bin").join("sh.exe");
    let sh = sh.to_str().unwrap();

    let given: String = hard_arguments
        .iter()
        .map(|argument| format!("<{argument}>"))
        .collect();
    assert_eq!(answer_of(sh, &wanted, None), given);
    assert_eq!(answer_of("sort", &[], Some("b\r\na\r\n")), "a\r\nb\r\n");
    let folder = answer_of("cmd", &["/c", "cd"], None);
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    assert_eq!(std::fs::canonicalize(folder.trim()).unwrap(), temp);
    assert_eq!(
        answer_of(
            sh,
            &["-c", "printf '%s|%s' \"$PANEFLOW_GIVEN\" \"$OS\""],
            None
        ),
        "caf\u{e9} = \"x\"|"
    );
}

#[test]
fn a_program_that_is_nowhere_is_reported_as_not_found() {
    let launch = Launch::without_network_shares(Command::new("no-such-program-of-paneflow"));
    let error = run_with_timeout(launch, Duration::from_secs(5), 1024).unwrap_err();
    let is_not_found = matches!(
        &error,
        ProcError::Spawn(source) if source.kind() == std::io::ErrorKind::NotFound
    );
    assert!(is_not_found, "{error}");
}

#[test]
fn a_program_without_shares_ends_at_its_deadline() {
    let mut command = Command::new("ping");
    command.args(["-n", "60", "127.0.0.1"]);
    let launch = Launch::without_network_shares(command);
    let error = run_with_timeout(launch, Duration::from_millis(300), 1 << 20).unwrap_err();
    assert!(matches!(error, ProcError::Timeout), "{error}");
}

#[test]
#[ignore = "ended at a random moment by the test of a killed Paneflow"]
fn fixture_that_launches_without_end() {
    let program = std::env::var_os(GIVEN).unwrap();
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| loop {
                let launch = Launch::without_network_shares(Command::new(&program));
                run_with_timeout(launch, Duration::from_secs(30), 1 << 20).unwrap();
            });
        }
    });
}

#[test]
fn a_killed_paneflow_leaves_nothing_it_was_launching() {
    let folder = std::env::temp_dir().join(format!("paneflow-killed-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let name = format!("pf-left-{}.exe", std::process::id());
    let program = folder.join(&name);
    std::fs::copy(r"C:\Windows\System32\hostname.exe", &program).unwrap();
    for round in 0..ROUNDS {
        let mut paneflow = fixture(
            child_test::name(fixture_that_launches_without_end),
            &program,
        )
        .spawn()
        .unwrap();
        thread::sleep(Duration::from_millis(150 + round * 7 % 60));
        assert!(paneflow.try_wait().unwrap().is_none());
        paneflow.kill().unwrap();
        paneflow.wait().unwrap();
    }
    thread::sleep(Duration::from_secs(2));

    let listed = Command::new("tasklist")
        .args(["/NH", "/FO", "CSV", "/FI", &format!("IMAGENAME eq {name}")])
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let left = listed.lines().filter(|line| line.contains(&name)).count();
    let _ = Command::new("taskkill").args(["/F", "/IM", &name]).output();
    thread::sleep(Duration::from_millis(500));
    let _ = std::fs::remove_dir_all(&folder);
    assert_eq!(left, 0, "{listed}");
}
