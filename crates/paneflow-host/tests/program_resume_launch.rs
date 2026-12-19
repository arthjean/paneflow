#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::host::{AttemptOutcome, ResumeRequest};
use paneflow_host::manifest::{manifest_path, read_manifest};
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};
use paneflow_program_resume::RecordId;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(30);
const FIXTURE_NAME: &str = "paneflow-session-fixture";
const EXACT_ARGV: [&str; 8] = [
    FIXTURE_NAME,
    "argv-dump",
    "$(reboot)",
    "a;b&c",
    "naïve",
    "*",
    "-n",
    "two words",
];

fn trusting_rules(work: &Path) -> String {
    let work = work.display();
    serde_json::json!({
        "terminal": {
            "program_resume": {
                "rules": {
                    "argv-dump": {
                        "command": &EXACT_ARGV[..6],
                        "flags": { "-n": { "values": 1 } }
                    },
                    "again": {
                        "command": [FIXTURE_NAME, "resume-report", format!("cwd:{work}"), "report:again"]
                    },
                    "self-report": {
                        "command": [FIXTURE_NAME, "resume-report", format!("cwd:{work}"), format!("report:{FIXTURE_NAME}")]
                    },
                    "wrapper": {
                        "command": [WRAPPER_NAME, "resume-report", format!("cwd:{work}"), format!("report:{WRAPPER_NAME}"), "await", "clear"]
                    },
                    "true": { "command": ["true", "argv-dump", "builtin"] },
                    "missing": {
                        "command": ["paneflow-no-such-program"],
                        "flags": { "--flag": "keep" }
                    }
                }
            }
        }
    })
    .to_string()
}

fn built(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_paneflow-server"))
        .parent()
        .unwrap()
        .join(name);
    assert!(
        path.is_file(),
        "{} is missing: build the workspace binaries first (cargo build --workspace, or run the suite with --workspace)",
        path.display()
    );
    path
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + OUTCOME_DEADLINE;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn copy_executable(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
}

struct Bench {
    home: tempfile::TempDir,
    _outside: tempfile::TempDir,
    tools: PathBuf,
    work: PathBuf,
    host: Option<std::process::Child>,
}

impl Bench {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let helpers = home
            .path()
            .join("cache")
            .join("bin")
            .join(paneflow_host::helpers::HELPER_VERSION);
        std::fs::create_dir_all(&helpers).unwrap();
        copy_executable(&built("paneflow-resume"), &helpers.join("paneflow-resume"));
        copy_executable(
            &built("paneflow-ai-hook"),
            &helpers.join("paneflow-ai-hook"),
        );
        let outside = tempfile::tempdir().unwrap();
        let tools = outside.path().join("tools");
        let work = home.path().join("work");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        copy_executable(
            Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
            &tools.join(FIXTURE_NAME),
        );
        std::fs::write(home.path().join("paneflow.json"), trusting_rules(&work)).unwrap();
        let mut bench = Self {
            home,
            _outside: outside,
            tools,
            work,
            host: None,
        };
        bench.start_host();
        bench
    }

    fn start_host(&mut self) {
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(self.home.path())
            .arg("serve")
            .env("HOME", self.home.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        self.host = Some(process);
    }

    fn kill_host(&mut self) {
        use std::os::unix::process::ExitStatusExt;
        let mut process = self.host.take().unwrap();
        let pid = libc::pid_t::try_from(process.id()).unwrap();
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        let status = process.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(self.home.path());
        let hello = ClientHello::local("program-resume-launch-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn create(&self, shell: &str, extra_env: &[(&str, &str)]) -> SessionId {
        let mut env = HashMap::new();
        let args = paneflow_launch::shell::setup_shell_integration(
            Some(&self.home.path().join("shell")),
            shell,
            &mut env,
        );
        let mut env: std::collections::BTreeMap<String, String> = env.into_iter().collect();
        env.insert("HOME".into(), self.home.path().display().to_string());
        env.insert(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", self.tools.display()),
        );
        for (key, value) in extra_env {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        self.client()
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                args,
                env,
                cwd: Some(self.home.path().display().to_string()),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        let mut client = self.client();
        let generation = client.inspect(session).unwrap().manifest.generation;
        client
            .input(session, generation, format!("{line}\n").as_bytes())
            .unwrap();
    }

    fn report_from_the_pane(&self, session: &SessionId, argv: &[&str]) -> RecordId {
        self.report_with(session, argv, "")
    }

    fn report_in_the_background(&self, session: &SessionId, argv: &[&str]) -> RecordId {
        self.report_with(session, argv, " < /dev/null &")
    }

    fn report_with(&self, session: &SessionId, argv: &[&str], suffix: &str) -> RecordId {
        self.report_as(session, FIXTURE_NAME, argv, suffix)
    }

    fn report_as(
        &self,
        session: &SessionId,
        reporter: &str,
        argv: &[&str],
        suffix: &str,
    ) -> RecordId {
        self.type_line(
            session,
            &format!(
                "{reporter} resume-report 'cwd:{}' 'report:{}'{suffix}",
                self.work.display(),
                argv.join(",")
            ),
        );
        let manifest = manifest_path(self.home.path(), session);
        wait_for("the record reaching the manifest", || {
            read_manifest(&manifest)
                .ok()?
                .program_resume
                .records()
                .first()
                .map(|record| record.id)
        })
    }

    fn summary(&self, session: &SessionId) -> SessionSummary {
        self.client().inspect(session).unwrap()
    }

    fn summary_until(
        &self,
        session: &SessionId,
        what: &str,
        mut done: impl FnMut(&SessionSummary) -> bool,
    ) -> SessionSummary {
        wait_for(what, || {
            let summary = self.summary(session);
            done(&summary).then_some(summary)
        })
    }

    fn screen_until(&self, session: &SessionId, marker: &str) -> String {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let text = self
                .client()
                .text(session)
                .map(|text| text.text)
                .unwrap_or_default();
            if text.contains(marker) {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "{marker:?} never reached the pane: {text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn lose_and_resume(&mut self, session: &SessionId, record: RecordId) -> SessionSummary {
        self.lose_then_resume(session, record, |_| {})
    }

    fn lose_then_resume(
        &mut self,
        session: &SessionId,
        record: RecordId,
        while_lost: impl FnOnce(&Self),
    ) -> SessionSummary {
        self.kill_host();
        while_lost(self);
        self.start_host();
        let lost = self.summary(session);
        assert!(!lost.live);
        let candidate = lost
            .resume_candidate
            .expect("a lost session offers its record");
        assert_eq!(candidate.record, record);
        assert_eq!(candidate.blocked, None);
        self.client()
            .restart_resuming(
                session,
                None,
                &ResumeRequest {
                    record: Some(record),
                },
            )
            .unwrap()
    }

    fn dump(&self) -> (Vec<Vec<u8>>, u32) {
        let dump = wait_for("the resumed program's argv dump", || {
            std::fs::read(self.work.join("argv.pid")).ok()?;
            std::fs::read(self.work.join("argv.dump")).ok()
        });
        let pid = std::fs::read_to_string(self.work.join("argv.pid"))
            .unwrap()
            .parse()
            .unwrap();
        let mut elements: Vec<Vec<u8>> =
            dump.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect();
        assert_eq!(elements.pop(), Some(Vec::new()), "the dump ends with a NUL");
        (elements, pid)
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(mut process) = self.host.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

fn exact_argv() -> Vec<Vec<u8>> {
    EXACT_ARGV
        .iter()
        .map(|element| element.as_bytes().to_vec())
        .collect()
}

fn resume_exactly_in(shell: &str) -> Vec<Vec<u8>> {
    let mut bench = Bench::new();
    let session = bench.create(shell, &[]);
    let record = bench.report_from_the_pane(&session, &EXACT_ARGV);
    let restarted = bench.lose_and_resume(&session, record);
    let attempt = restarted
        .resume_attempt
        .expect("the restart names its attempt");
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared);
    let (dump, pid) = bench.dump();
    let summary = bench.summary_until(
        &session,
        "the record moving to the resumed program",
        |summary| {
            summary
                .manifest
                .program_resume
                .records()
                .first()
                .is_some_and(|record| record.owner.pid == pid)
        },
    );
    let candidate = summary.resume_candidate.unwrap();
    assert!(
        !candidate.settled,
        "a started attempt stays unsettled until input or a report"
    );
    assert_eq!(
        summary.resume_attempt.unwrap().outcome,
        AttemptOutcome::Started
    );
    dump
}

#[test]
fn a_killed_host_resumes_the_program_in_bash_with_its_exact_argv_and_hands_it_the_record() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let record = bench.report_from_the_pane(&session, &EXACT_ARGV);
    let restarted = bench.lose_and_resume(&session, record);
    let attempt = restarted.resume_attempt.clone().unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared);
    assert_eq!(attempt.record, Some(record));
    assert_eq!(restarted.manifest.cwd, bench.work.display().to_string());

    let (dump, pid) = bench.dump();
    assert_eq!(dump, exact_argv());
    let cmdline = process_arguments(pid);
    assert!(cmdline.starts_with(b"paneflow-session-fixture\0argv-dump\0"));

    let summary = bench.summary_until(
        &session,
        "the record moving to the resumed program",
        |summary| {
            summary
                .manifest
                .program_resume
                .records()
                .first()
                .is_some_and(|record| record.owner.pid == pid)
        },
    );
    assert_eq!(
        summary.resume_attempt.as_ref().unwrap().outcome,
        AttemptOutcome::Started
    );
    assert!(!summary.resume_candidate.as_ref().unwrap().settled);

    let on_disk = read_manifest(&manifest_path(bench.home.path(), &session)).unwrap();
    assert!(
        on_disk
            .launch
            .env
            .keys()
            .all(|key| key != "PANEFLOW_RESUME_HANDOFF" && key != "OSC7577_TOKEN"),
        "{:?}",
        on_disk.launch.env.keys().collect::<Vec<_>>()
    );
    assert!(
        std::fs::read_dir(bench.home.path().join("sessions").join(session.as_str()))
            .map(|entries| entries
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".handoff")))
            .unwrap_or(true),
        "the launcher deleted the handoff"
    );

    bench.kill_host();
    bench.start_host();
    let after_crash = bench.summary(&session);
    let candidate = after_crash.resume_candidate.unwrap();
    assert_eq!(candidate.owner_pid, pid);
    assert!(
        !candidate.settled,
        "a host killed during a started attempt leaves it unsettled"
    );
}

#[test]
fn the_first_typed_input_after_a_resume_settles_its_attempt() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let record = bench.report_from_the_pane(&session, &EXACT_ARGV);
    bench.lose_and_resume(&session, record);
    let (_, pid) = bench.dump();
    bench.summary_until(&session, "the started report", |summary| {
        summary
            .resume_attempt
            .as_ref()
            .map(|attempt| attempt.outcome)
            == Some(AttemptOutcome::Started)
            && summary
                .manifest
                .program_resume
                .records()
                .first()
                .is_some_and(|record| record.owner.pid == pid)
    });
    bench.type_line(&session, "");
    let settled = bench.summary_until(&session, "the attempt settling on input", |summary| {
        summary
            .resume_candidate
            .as_ref()
            .is_some_and(|candidate| candidate.settled)
    });
    assert_eq!(
        settled.resume_attempt.unwrap().outcome,
        AttemptOutcome::Settled
    );
}

#[test]
fn only_the_window_typing_settles_an_attempt_and_a_program_send_through_it_never_does() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let record = bench.report_from_the_pane(&session, &EXACT_ARGV);
    bench.lose_and_resume(&session, record);
    let (_, pid) = bench.dump();
    bench.summary_until(&session, "the started report", |summary| {
        summary
            .resume_attempt
            .as_ref()
            .map(|attempt| attempt.outcome)
            == Some(AttemptOutcome::Started)
    });
    let manifest = manifest_path(bench.home.path(), &session);
    let settled_on_disk = || {
        read_manifest(&manifest)
            .ok()?
            .program_resume
            .records()
            .iter()
            .find(|record| record.owner.pid == pid)
            .map(|record| record.settled())
    };
    wait_for("the resumed record reaching the disk unsettled", || {
        (settled_on_disk() == Some(false)).then_some(())
    });

    let mut window = bench.client();
    let generation = window.inspect(&session).unwrap().manifest.generation;
    let sent = window
        .input_from(
            &session,
            generation,
            b"\n",
            paneflow_host::InputOrigin::Program,
        )
        .unwrap();
    assert_eq!(sent, 1);
    let after_program = window.inspect(&session).unwrap();
    assert_eq!(
        after_program.resume_attempt.unwrap().outcome,
        AttemptOutcome::Started,
        "a program send through the window is not the user typing"
    );
    assert_eq!(settled_on_disk(), Some(false));

    let typed = window.input(&session, generation, b"\n").unwrap();
    assert_eq!(typed, 1);
    wait_for(
        "the window's typed line settling the record on disk",
        || (settled_on_disk() == Some(true)).then_some(()),
    );
    assert_eq!(
        bench.summary(&session).resume_attempt.unwrap().outcome,
        AttemptOutcome::Settled
    );
}

#[test]
fn a_resumed_owner_that_reports_again_settles_the_attempt_under_its_new_pid() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let work = bench.work.display().to_string();
    let reported = [
        FIXTURE_NAME,
        "resume-report",
        &format!("cwd:{work}"),
        "report:again",
    ];
    let record = bench.report_from_the_pane(&session, &reported);
    bench.lose_and_resume(&session, record);
    let settled = bench.summary_until(&session, "the resumed owner's own report", |summary| {
        summary
            .manifest
            .program_resume
            .records()
            .iter()
            .any(|record| record.argv == ["again"] && record.settled())
    });
    let owner = settled.manifest.program_resume.records()[0].owner.pid;
    assert_eq!(
        settled
            .resume_attempt
            .as_ref()
            .and_then(|attempt| attempt.pid),
        Some(owner)
    );
    assert_eq!(
        settled.resume_attempt.unwrap().outcome,
        AttemptOutcome::Settled
    );
}

fn assert_plain_shell_in(bench: &Bench, session: &SessionId, dir: &Path) {
    bench.summary_until(session, "the plain shell going live", |summary| {
        summary.live
    });
    bench.type_line(session, "printf 'd<%s>\\n' \"$PWD\"; echo plain-$((40+2))");
    let screen = bench.screen_until(session, "plain-42");
    let shown = screen
        .lines()
        .filter_map(|line| line.trim().strip_prefix("d<"))
        .filter_map(|rest| rest.strip_suffix('>'))
        .next_back()
        .unwrap_or_else(|| panic!("no directory line: {screen}"));
    assert_eq!(
        std::fs::canonicalize(shown).unwrap(),
        std::fs::canonicalize(dir).unwrap()
    );
    assert!(!bench.work.join("argv.dump").exists());
}

fn refused_with(summary: &SessionSummary, reason: &str) {
    let attempt = summary.resume_attempt.as_ref().unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Refused, "{attempt:?}");
    assert_eq!(attempt.reason.as_deref(), Some(reason));
}

#[test]
fn a_program_missing_from_path_is_untrusted_and_its_pane_is_a_plain_shell_in_its_directory() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let record = bench.report_from_the_pane(&session, &["paneflow-no-such-program", "--flag"]);
    let restarted = bench.lose_and_resume(&session, record);
    refused_with(&restarted, "program_not_found");
    assert_eq!(restarted.manifest.program_resume.records()[0].id, record);
    assert_plain_shell_in(&bench, &session, &bench.work);
}

#[test]
fn a_function_an_alias_and_a_builtin_named_like_the_program_never_run_instead_of_it() {
    let mut bench = Bench::new();
    std::fs::write(
        bench.home.path().join(".bashrc"),
        format!(
            "shopt -s expand_aliases\n{FIXTURE_NAME}() {{ echo function > '{work}/hijacked'; }}\nalias {FIXTURE_NAME}=\"echo alias > '{work}/hijacked'\"\ntrue() {{ echo function > '{work}/hijacked'; }}\n",
            work = bench.work.display()
        ),
    )
    .unwrap();
    copy_executable(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &bench.tools.join("true"),
    );
    let session = bench.create("/bin/bash", &[]);
    bench.type_line(
        &session,
        "unset -f true paneflow-session-fixture; unalias -a",
    );
    let record = bench.report_from_the_pane(&session, &EXACT_ARGV);
    bench.lose_and_resume(&session, record);
    let (dump, _) = bench.dump();
    assert_eq!(dump, exact_argv());
    assert!(!bench.work.join("hijacked").exists());

    std::fs::remove_file(bench.work.join("argv.dump")).unwrap();
    std::fs::remove_file(bench.work.join("argv.pid")).unwrap();
    let session = bench.create("/bin/bash", &[]);
    bench.type_line(
        &session,
        "unset -f true paneflow-session-fixture; unalias -a",
    );
    let true_path = bench.tools.join("true").display().to_string();
    let record = bench.report_as(&session, &true_path, &["true", "argv-dump", "builtin"], "");
    bench.lose_and_resume(&session, record);
    let (dump, _) = bench.dump();
    assert_eq!(
        dump,
        [b"true".to_vec(), b"argv-dump".to_vec(), b"builtin".to_vec()]
    );
    assert!(!bench.work.join("hijacked").exists());
}

fn installed(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([PathBuf::from("/usr/bin"), PathBuf::from("/bin")])
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .map(|path| path.display().to_string())
}

#[test]
fn zsh_delivers_the_same_exact_argv_as_bash() {
    if let Some(zsh) = installed("zsh") {
        assert_eq!(resume_exactly_in(&zsh), exact_argv());
    }
}

#[test]
fn fish_delivers_the_same_exact_argv_after_a_config_that_never_sees_the_handoff() {
    let Some(fish) = installed("fish") else {
        eprintln!("skipped: fish is not on PATH");
        return;
    };
    let mut bench = Bench::new();
    let config = bench.home.path().join(".config").join("fish");
    std::fs::create_dir_all(&config).unwrap();
    let seen = bench.home.path().join("seen-by-config");
    let user_tools = bench.home.path().join("user-tools");
    std::fs::create_dir_all(&user_tools).unwrap();
    std::fs::write(
        config.join("config.fish"),
        format!(
            "for name in PANEFLOW_RESUME_HANDOFF __paneflow_resume_handoff __paneflow_resume_launcher\n    set -q $name; and echo $name >> '{seen}'\nend\necho checked >> '{seen}'\nset -gx PATH '{tools}' $PATH\n",
            seen = seen.display(),
            tools = user_tools.display()
        ),
    )
    .unwrap();
    let session = bench.create(&fish, &[]);
    let record = bench.report_from_the_pane(&session, &EXACT_ARGV);
    bench.lose_and_resume(&session, record);
    let (dump, pid) = bench.dump();
    assert_eq!(dump, exact_argv());
    let checked = std::fs::read_to_string(&seen).unwrap();
    assert!(
        checked.lines().all(|line| line == "checked"),
        "config.fish saw a resume variable: {checked}"
    );
    let environ = process_environment(pid);
    let path = environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(b"PATH="))
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .unwrap_or_default();
    assert!(
        path.split(':')
            .any(|entry| entry == user_tools.display().to_string()),
        "the resumed program inherits the PATH config.fish set: {path}"
    );
}

#[test]
fn resume_calls_from_outside_the_window_or_outside_the_pane_are_refused() {
    let bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let record = bench.report_in_the_background(&session, &["nvim", "-S", "s.vim"]);
    let endpoint = paneflow_host::endpoint::host_endpoint_path(bench.home.path());

    let mut outsider = bench.client();
    let refused = outsider
        .call(
            "session.resume_attempt",
            serde_json::json!({"session": session, "attempt": "0123456789abcdef0123456789abcdef", "outcome": "failed", "reason": "not_found"}),
        )
        .unwrap_err();
    assert!(
        matches!(refused, paneflow_host::HostClientError::Rpc { .. }),
        "{refused}"
    );
    assert_eq!(
        bench.summary(&session).manifest.program_resume.records()[0].id,
        record
    );

    let other = bench.create("/bin/bash", &[]);
    let other_record = bench.report_in_the_background(&other, &EXACT_ARGV);
    let prepared = bench
        .client()
        .prepare_resume(
            &other,
            &ResumeRequest {
                record: Some(other_record),
            },
        )
        .unwrap();
    let other_owner = bench.summary(&other).manifest.program_resume.records()[0]
        .owner
        .pid;
    bench.type_line(
        &session,
        &format!(
            "{FIXTURE_NAME} call host '{}' control session.resume_attempt '{}' < /dev/null &",
            endpoint.display(),
            serde_json::json!({"session": other, "attempt": prepared.attempt.to_string(), "outcome": "started", "pid": std::process::id()})
        ),
    );
    let screen = bench.screen_until(&session, "call done");
    assert!(screen.contains("call error="), "{screen}");
    assert!(!screen.contains("call ok="), "{screen}");
    let untouched = bench.summary(&other);
    assert_eq!(
        untouched.manifest.program_resume.records()[0].owner.pid,
        other_owner
    );
    assert_eq!(
        untouched.resume_attempt.unwrap().outcome,
        AttemptOutcome::Prepared
    );

    for (index, (method, params)) in [
        (
            "session.prepare_resume",
            serde_json::json!({"session": session, "record": record.get()}),
        ),
        (
            "session.create",
            serde_json::json!({"shell": "/bin/bash", "resume": {"argv": ["nvim"], "cwd": "/"}}),
        ),
        (
            "session.discard_resume",
            serde_json::json!({"session": session, "record": record.get()}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        bench.type_line(
            &session,
            &format!(
                "{FIXTURE_NAME} call host '{}' control {method} '{params}' < /dev/null &",
                endpoint.display()
            ),
        );
        let answers = wait_for(&format!("the answer to {method}"), || {
            let text = bench.client().text(&session).ok()?.text;
            let answers: Vec<String> = text.split("call done").map(str::to_owned).collect();
            (answers.len() > index + 2).then_some(answers)
        });
        assert!(
            answers[index + 1].contains("call reason=principal_refused"),
            "{method}: {}",
            answers[index + 1]
        );
    }
    assert_eq!(
        bench.summary(&session).manifest.program_resume.records()[0].id,
        record
    );
}

fn self_reporting_argv(work: &str) -> [String; 4] {
    [
        FIXTURE_NAME.to_owned(),
        "resume-report".to_owned(),
        format!("cwd:{work}"),
        format!("report:{FIXTURE_NAME}"),
    ]
}

#[cfg(target_os = "linux")]
fn process_arguments(pid: u32) -> Vec<u8> {
    std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn process_environment(pid: u32) -> Vec<u8> {
    std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn process_arguments(pid: u32) -> Vec<u8> {
    procargs(pid)
        .map(|(arguments, _)| arguments)
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn process_environment(pid: u32) -> Vec<u8> {
    procargs(pid)
        .map(|(_, environment)| environment)
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn procargs(pid: u32) -> Option<(Vec<u8>, Vec<u8>)> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    let probed = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if probed != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    let read = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    buffer.truncate(size);
    let count = usize::try_from(i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?)).ok()?;
    let rest = buffer.get(4..)?;
    let after_path = rest.iter().position(|byte| *byte == 0)?;
    let start = after_path + rest[after_path..].iter().position(|byte| *byte != 0)?;
    let mut fields = rest[start..].split(|byte| *byte == 0);
    let mut arguments = Vec::new();
    for _ in 0..count {
        arguments.extend_from_slice(fields.next()?);
        arguments.push(0);
    }
    let mut environment = Vec::new();
    for field in fields.take_while(|field| !field.is_empty()) {
        environment.extend_from_slice(field);
        environment.push(0);
    }
    Some((arguments, environment))
}

fn cmdline_of(pid: u32) -> Vec<String> {
    let raw = process_arguments(pid);
    let mut elements: Vec<String> = raw
        .split(|byte| *byte == 0)
        .map(|element| String::from_utf8_lossy(element).into_owned())
        .collect();
    if elements.last().is_some_and(String::is_empty) {
        elements.pop();
    }
    elements
}

#[test]
fn a_sigkilled_host_resumes_the_reporting_fixture_whose_new_report_settles_it_under_its_new_pid() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let reported = self_reporting_argv(&bench.work.display().to_string());
    let reported_refs: Vec<&str> = reported.iter().map(String::as_str).collect();
    let record = bench.report_from_the_pane(&session, &reported_refs);
    let first_owner = bench.summary(&session).manifest.program_resume.records()[0]
        .owner
        .pid;
    assert_eq!(
        cmdline_of(first_owner)[..2],
        [FIXTURE_NAME, "resume-report"]
    );

    let restarted = bench.lose_and_resume(&session, record);
    let attempt = restarted.resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared);
    assert_eq!(attempt.record, Some(record));

    let settled = bench.summary_until(&session, "the resumed fixture's own report", |summary| {
        summary
            .resume_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.outcome == AttemptOutcome::Settled)
            && summary
                .manifest
                .program_resume
                .records()
                .iter()
                .any(|record| record.argv == [FIXTURE_NAME] && record.settled())
    });
    let records = settled.manifest.program_resume.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let owner = records[0].owner.pid;
    assert_ne!(
        owner, first_owner,
        "the record moved to the resumed process"
    );
    assert_eq!(settled.resume_attempt.unwrap().pid, Some(owner));
    assert_eq!(
        cmdline_of(owner),
        reported,
        "the resumed fixture runs with the argv it reported"
    );
    assert!(settled.resume_candidate.unwrap().settled);
}

#[test]
fn a_fixture_removed_from_path_while_the_host_is_dead_is_untrusted_and_leaves_a_plain_shell() {
    let mut bench = Bench::new();
    let session = bench.create("/bin/bash", &[]);
    let reported = self_reporting_argv(&bench.work.display().to_string());
    let reported_refs: Vec<&str> = reported.iter().map(String::as_str).collect();
    let record = bench.report_from_the_pane(&session, &reported_refs);
    let restarted = bench.lose_then_resume(&session, record, |bench| {
        std::fs::remove_file(bench.tools.join(FIXTURE_NAME)).unwrap();
    });
    refused_with(&restarted, "program_not_found");
    assert_plain_shell_in(&bench, &session, &bench.work);
}

const WRAPPER_NAME: &str = "paneflow-wrapper";

fn install_child_spawning_wrapper(bench: &Bench) {
    use std::os::unix::fs::PermissionsExt;
    let wrapper = bench.tools.join(WRAPPER_NAME);
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\n{FIXTURE_NAME} \"$@\"\nstatus=$?\nexit $status\n"),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_child_that_reports_its_wrapper_is_untrusted_and_its_pane_is_a_plain_shell() {
    let mut bench = Bench::new();
    install_child_spawning_wrapper(&bench);
    let session = bench.create("/bin/bash", &[]);
    let work = bench.work.display().to_string();
    let reported = [
        WRAPPER_NAME,
        "resume-report",
        &format!("cwd:{work}"),
        &format!("report:{WRAPPER_NAME}"),
        "await",
        "clear",
    ];
    let record = bench.report_from_the_pane(&session, &reported);
    let owner = bench.summary(&session).manifest.program_resume.records()[0]
        .owner
        .pid;
    assert_eq!(cmdline_of(owner)[..2], [FIXTURE_NAME, "resume-report"]);
    let restarted = bench.lose_and_resume(&session, record);
    refused_with(&restarted, "program_differs");
    assert_plain_shell_in(&bench, &session, &bench.work);
}

const FAKE_FX: &str = "fx";

fn install_fake_fx(bench: &Bench) -> String {
    copy_executable(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &bench.tools.join(FAKE_FX),
    );
    bench
        .home
        .path()
        .join(".fx")
        .join("sessions")
        .join("v2")
        .join("a-b_c1234567")
        .display()
        .to_string()
}

fn inspect_with_the_cli(bench: &Bench, session: &SessionId) -> serde_json::Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
        .arg("--home")
        .arg(bench.home.path())
        .args(["session", "inspect", session.as_str()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn a_killed_host_restarts_the_session_folder_a_fake_fx_reported_with_its_pane_token() {
    let mut bench = Bench::new();
    let folder = install_fake_fx(&bench);
    let session = bench.create("/bin/bash", &[]);
    let work = bench.work.display().to_string();
    let reported = [FAKE_FX, "--resume", folder.as_str()];
    bench.type_line(
        &session,
        &format!(
            "{FAKE_FX} resume-report 'cwd:{work}' 'report:{}'",
            reported.join(",")
        ),
    );
    let manifest = manifest_path(bench.home.path(), &session);
    let record = wait_for("the fx record reaching the manifest", || {
        read_manifest(&manifest)
            .ok()?
            .program_resume
            .records()
            .first()
            .map(|record| record.id)
    });
    let reporter = bench.summary(&session).manifest.program_resume.records()[0]
        .owner
        .pid;
    assert_eq!(cmdline_of(reporter)[..2], [FAKE_FX, "resume-report"]);

    let inspected = inspect_with_the_cli(&bench, &session);
    let stored = &inspected["program_resume"]["records"][0];
    assert_eq!(stored["argv"], serde_json::json!(reported));
    assert_eq!(stored["cwd"], serde_json::json!(work));

    let restarted = bench.lose_and_resume(&session, record);
    assert_eq!(
        restarted.resume_attempt.unwrap().outcome,
        AttemptOutcome::Prepared
    );
    let (dump, pid) = bench.dump();
    let expected: Vec<Vec<u8>> = reported
        .iter()
        .map(|element| element.as_bytes().to_vec())
        .collect();
    assert_eq!(dump, expected);
    assert_eq!(cmdline_of(pid), reported);
    bench.summary_until(&session, "the record moving to the resumed fx", |summary| {
        summary
            .manifest
            .program_resume
            .records()
            .first()
            .is_some_and(|record| record.owner.pid == pid && record.argv == reported)
    });
}

#[test]
fn a_fake_fx_report_signed_with_another_token_stores_no_record() {
    let bench = Bench::new();
    let folder = install_fake_fx(&bench);
    let session = bench.create("/bin/bash", &[]);
    bench.type_line(
        &session,
        &format!(
            "{FAKE_FX} resume-report 'cwd:{}' 'forged:{FAKE_FX},--resume,{folder}'",
            bench.work.display()
        ),
    );
    bench.screen_until(&session, "fixture step 1 forged");
    let summary = bench.summary(&session);
    assert!(
        summary.manifest.program_resume.is_empty(),
        "{:?}",
        summary.manifest.program_resume.records()
    );
    assert!(summary.resume_candidate.is_none());
}

const FAKE_OPENCODE: &str = "opencode";
const OPENCODE_SESSION: &str = "ses_0123456789abABCDEFGHIJKLMN";

fn install_fake_opencode(bench: &Bench) {
    copy_executable(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &bench.tools.join(FAKE_OPENCODE),
    );
}

#[test]
fn a_killed_host_restarts_the_session_a_fake_opencode_reported_with_its_pane_token() {
    let mut bench = Bench::new();
    install_fake_opencode(&bench);
    let session = bench.create("/bin/bash", &[]);
    let work = bench.work.display().to_string();
    let reported = [FAKE_OPENCODE, "--session", OPENCODE_SESSION];
    bench.type_line(
        &session,
        &format!(
            "{FAKE_OPENCODE} resume-report 'cwd:{work}' 'report:{}'",
            reported.join(",")
        ),
    );
    let manifest = manifest_path(bench.home.path(), &session);
    let record = wait_for("the opencode record reaching the manifest", || {
        read_manifest(&manifest)
            .ok()?
            .program_resume
            .records()
            .first()
            .map(|record| record.id)
    });

    let inspected = inspect_with_the_cli(&bench, &session);
    let stored = &inspected["program_resume"]["records"][0];
    assert_eq!(stored["argv"], serde_json::json!(reported));
    assert_eq!(stored["cwd"], serde_json::json!(work));

    let restarted = bench.lose_and_resume(&session, record);
    assert_eq!(
        restarted.resume_attempt.unwrap().outcome,
        AttemptOutcome::Prepared
    );
    let (dump, pid) = bench.dump();
    let expected: Vec<Vec<u8>> = reported
        .iter()
        .map(|element| element.as_bytes().to_vec())
        .collect();
    assert_eq!(dump, expected);
    assert_eq!(cmdline_of(pid), reported);
}

#[test]
fn a_fake_opencode_report_signed_with_another_token_stores_no_record() {
    let bench = Bench::new();
    install_fake_opencode(&bench);
    let session = bench.create("/bin/bash", &[]);
    bench.type_line(
        &session,
        &format!(
            "{FAKE_OPENCODE} resume-report 'cwd:{}' 'forged:{FAKE_OPENCODE},--session,{OPENCODE_SESSION}'",
            bench.work.display()
        ),
    );
    bench.screen_until(&session, "fixture step 1 forged");
    let summary = bench.summary(&session);
    assert!(
        summary.manifest.program_resume.is_empty(),
        "{:?}",
        summary.manifest.program_resume.records()
    );
    assert!(summary.resume_candidate.is_none());
}

const VIBE_SESSION: &str = "0f4b5995-1d01-4a39-9a41-0e025a6f0d88";

struct FakeVibe {
    _root: tempfile::TempDir,
    launcher: String,
    launched_as: PathBuf,
}

fn install_fake_vibe(bench: &Bench, inside_root: bool) -> FakeVibe {
    use std::os::unix::fs::PermissionsExt;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("root");
    let bin = root.join("bin");
    let binary_dir = if inside_root {
        root.join("lib")
            .join("python3.14")
            .join("site-packages")
            .join("vibe")
            .join("_bin")
    } else {
        scratch.path().join("elsewhere")
    };
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&binary_dir).unwrap();
    let binary = binary_dir.join("vibe-rs");
    copy_executable(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &binary,
    );
    let launched_as = bench.work.join("launcher.argv0");
    let launcher = bin.join("vibe");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/bash\nprintf '%s' \"$0\" > '{}'\nexec -a vibe '{}' \"$@\"\n",
            launched_as.display(),
            binary.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    FakeVibe {
        launcher: launcher.display().to_string(),
        launched_as,
        _root: scratch,
    }
}

fn report_through_the_fake_vibe(bench: &Bench, vibe: &FakeVibe) -> (SessionId, RecordId) {
    let session = bench.create("/bin/bash", &[]);
    let reported = [vibe.launcher.as_str(), "--resume", VIBE_SESSION];
    bench.type_line(
        &session,
        &format!(
            "'{}' resume-report 'cwd:{}' 'report:{}'",
            vibe.launcher,
            bench.work.display(),
            reported.join(",")
        ),
    );
    let manifest = manifest_path(bench.home.path(), &session);
    let record = wait_for("the vibe record reaching the manifest", || {
        read_manifest(&manifest)
            .ok()?
            .program_resume
            .records()
            .first()
            .map(|record| record.id)
    });
    let stored = bench.summary(&session).manifest.program_resume.records()[0].clone();
    assert_eq!(stored.argv, reported);
    assert_eq!(cmdline_of(stored.owner.pid)[..2], ["vibe", "resume-report"]);
    std::fs::remove_file(&vibe.launched_as).unwrap();
    (session, record)
}

#[test]
fn a_killed_host_restarts_a_fake_vibe_launcher_that_execs_its_binary_inside_its_install_folder() {
    let mut bench = Bench::new();
    let vibe = install_fake_vibe(&bench, true);
    let (session, record) = report_through_the_fake_vibe(&bench, &vibe);

    let restarted = bench.lose_and_resume(&session, record);
    let attempt = restarted.resume_attempt.expect("a resume attempt");
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared, "{attempt:?}");
    assert_eq!(attempt.reason, None, "{attempt:?}");
    let (dump, pid) = bench.dump();
    assert_eq!(
        dump,
        [
            b"vibe".to_vec(),
            b"--resume".to_vec(),
            VIBE_SESSION.as_bytes().to_vec()
        ]
    );
    assert_eq!(cmdline_of(pid), ["vibe", "--resume", VIBE_SESSION]);
    assert_eq!(
        std::fs::read_to_string(&vibe.launched_as).unwrap(),
        vibe.launcher
    );
}

#[test]
fn a_fake_vibe_binary_outside_its_launcher_install_folder_is_untrusted_and_nothing_runs() {
    let mut bench = Bench::new();
    let vibe = install_fake_vibe(&bench, false);
    let (session, record) = report_through_the_fake_vibe(&bench, &vibe);

    let restarted = bench.lose_and_resume(&session, record);
    refused_with(&restarted, "program_differs");
    assert_plain_shell_in(&bench, &session, &bench.work);
    assert!(!vibe.launched_as.exists());
}

const FAKE_GOOSE: &str = "goose";
const GOOSE_SESSION: &str = "20261211_3";
const GOOSE_RESUME: [&str; 5] = [
    FAKE_GOOSE,
    "session",
    "--resume",
    "--session-id",
    GOOSE_SESSION,
];

fn install_fake_goose(bench: &Bench) {
    copy_executable(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &bench.tools.join(FAKE_GOOSE),
    );
}

fn report_through_the_fake_goose(
    bench: &Bench,
    session: &SessionId,
    cwd: &Path,
    after: &str,
) -> RecordId {
    bench.type_line(
        session,
        &format!(
            "{FAKE_GOOSE} resume-report 'cwd:{}' 'report:{}'{after}",
            cwd.display(),
            GOOSE_RESUME.join(",")
        ),
    );
    let manifest = manifest_path(bench.home.path(), session);
    let record = wait_for("the goose record reaching the manifest", || {
        read_manifest(&manifest)
            .ok()?
            .program_resume
            .records()
            .first()
            .map(|record| record.id)
    });
    let stored = bench.summary(session).manifest.program_resume.records()[0].clone();
    assert_eq!(stored.argv, GOOSE_RESUME);
    assert_eq!(stored.cwd, cwd.display().to_string());
    assert_eq!(
        cmdline_of(stored.owner.pid)[..2],
        [FAKE_GOOSE, "resume-report"]
    );
    record
}

#[test]
fn a_killed_host_restarts_the_exact_session_a_fake_goose_reported_in_its_folder_without_a_banner() {
    let mut bench = Bench::new();
    install_fake_goose(&bench);
    let session = bench.create("/bin/bash", &[]);
    let record = report_through_the_fake_goose(&bench, &session, &bench.work, "");

    let restarted = bench.lose_and_resume(&session, record);
    let attempt = restarted.resume_attempt.expect("a resume attempt");
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared, "{attempt:?}");
    assert_eq!(attempt.reason, None, "{attempt:?}");
    assert_eq!(restarted.manifest.cwd, bench.work.display().to_string());
    let (dump, pid) = bench.dump();
    let expected: Vec<Vec<u8>> = GOOSE_RESUME
        .iter()
        .map(|element| element.as_bytes().to_vec())
        .collect();
    assert_eq!(dump, expected);
    assert_eq!(cmdline_of(pid), GOOSE_RESUME);
}

#[test]
fn a_fake_goose_that_sent_clear_comes_back_as_a_plain_shell_after_a_killed_host() {
    let mut bench = Bench::new();
    install_fake_goose(&bench);
    let session = bench.create("/bin/bash", &[]);
    report_through_the_fake_goose(&bench, &session, &bench.work, " await clear");
    bench.type_line(&session, "");
    let manifest = manifest_path(bench.home.path(), &session);
    wait_for(
        "the clear removing the goose record from the manifest",
        || {
            read_manifest(&manifest)
                .ok()
                .filter(|manifest| manifest.program_resume.is_empty())
        },
    );

    bench.kill_host();
    bench.start_host();
    let lost = bench.summary(&session);
    assert!(!lost.live);
    assert!(lost.resume_candidate.is_none(), "{lost:?}");
    let restarted = bench.client().restart(&session, None).unwrap();
    assert!(restarted.resume_attempt.is_none(), "{restarted:?}");
    assert_plain_shell_in(&bench, &session, bench.home.path());
}

#[test]
fn a_fake_goose_record_whose_folder_was_deleted_runs_nothing_after_a_killed_host() {
    let mut bench = Bench::new();
    install_fake_goose(&bench);
    let gone = bench.work.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let session = bench.create("/bin/bash", &[]);
    let record = report_through_the_fake_goose(&bench, &session, &gone, "");

    bench.kill_host();
    std::fs::remove_dir(&gone).unwrap();
    bench.start_host();
    let lost = bench.summary(&session);
    assert!(!lost.live);
    let candidate = lost.resume_candidate.expect("the record stays a candidate");
    assert_eq!(candidate.record, record);
    assert_eq!(
        candidate.blocked,
        Some(paneflow_host::host::ResumeRefusal::DirGone)
    );
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    refused_with(&restarted, "dir_gone");
    assert_plain_shell_in(&bench, &session, bench.home.path());
    assert!(!gone.exists());
}
