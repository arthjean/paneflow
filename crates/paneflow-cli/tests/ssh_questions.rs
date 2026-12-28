use std::collections::VecDeque;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_host::ssh::{
    ASKPASS_ENV, Answer, Asker, Question, QuestionKind, Questions, REFUSED, Secret, UNATTENDED,
};
use paneflow_wire::link::{Link, LinkHello};
use paneflow_wire::{Duplex, Endpoint};
use serde_json::json;

use crate::cli_headless::{assert_terminal_round_trip, command, configured_home, ssh_fixture};
use crate::support::ServerProcess;

const SETTLE: Duration = Duration::from_secs(60);
const CONTROLLER_ENV: &str = "PANEFLOW_TEST_SSH_CONTROLLER";
const REMOTE_ENV: &str = "PANEFLOW_TEST_SSH_REMOTE";
const BIN_ENV: &str = "PANEFLOW_TEST_SSH_BIN";
const PASSPHRASE: &str = "open sésame";
const PASSWORD: &str = "hunter2";

struct Lab {
    bin: PathBuf,
}

impl Lab {
    fn count(&self, what: &str) -> usize {
        std::fs::read(self.bin.join(what)).map_or(0, |marks| marks.len())
    }

    fn logins(&self) -> usize {
        self.count("logins")
    }

    fn endpoint(&self, user: &str, questions: &Questions) -> Endpoint {
        paneflow_host::remote::address_endpoint(&format!("ssh://{user}@lab"), questions).unwrap()
    }

    fn open(&self, user: &str, questions: &Questions) -> Result<Link, String> {
        Link::open(
            self.endpoint(user, questions),
            LinkHello::new("cli", "ssh-questions", "1"),
            |_, _| {},
        )
        .map_err(|error| error.message)
    }
}

fn with_a_lab(name: &str, body: impl FnOnce(&Lab)) {
    if let Some(bin) = std::env::var_os(BIN_ENV) {
        body(&Lab { bin: bin.into() });
        return;
    }
    let bin = tempfile::tempdir().unwrap();
    let remote = configured_home(json!({}));
    let _server = ServerProcess::start(remote.path());
    let ran = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("PATH", ssh_fixture(bin.path()))
        .env(CONTROLLER_ENV, crate::paneflow_executable())
        .env(REMOTE_ENV, remote.path())
        .env(BIN_ENV, bin.path())
        .status()
        .unwrap();
    assert!(ran.success());
}

fn with_input_open(mut command: Command) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + SETTLE;
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!("the CLI waited for input: {output:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn cli_no_prompt_keeps_authenticated_ssh_and_refuses_host_keys_and_passwords() {
    let name = crate::child::name(
        cli_no_prompt_keeps_authenticated_ssh_and_refuses_host_keys_and_passwords,
    );
    with_a_lab(name, |lab| {
        let local = configured_home(json!({}));
        let _server = ServerProcess::start(local.path());
        let home = local.path();
        let live = with_input_open(command(
            home,
            &[
                "--no-prompt",
                "-S",
                "ssh://probe@lab:2222",
                "api",
                "call",
                "server.version",
            ],
        ));
        assert!(live.status.success(), "{live:?}");
        let answer: serde_json::Value = serde_json::from_slice(&live.stdout).unwrap();
        assert!(answer["api_revision"].is_u64(), "{answer}");

        let saved = command(home, &["hosts", "add", "lab", "ssh://password@lab"])
            .output()
            .unwrap();
        assert!(saved.status.success(), "{saved:?}");
        for (args, inherited, need) in [
            (
                &["-S", "lab", "forward", "ls", "--no-prompt"][..],
                None,
                "a credential",
            ),
            (
                &["-S", "ssh://everything@lab", "api", "list", "--no-prompt"][..],
                None,
                "host key confirmation",
            ),
            (
                &["--no-prompt", "api", "call", "server.version"][..],
                Some("lab"),
                "a credential",
            ),
            (
                &["--no-prompt", "api", "call", "server.version"][..],
                Some("ssh://everything@lab"),
                "host key confirmation",
            ),
        ] {
            let mut probe = command(home, args);
            if let Some(inherited) = inherited {
                probe.env(paneflow_home::SERVER_ENV, inherited);
            }
            let refused = with_input_open(probe);
            let error = String::from_utf8_lossy(&refused.stderr);
            assert_eq!(refused.status.code(), Some(3), "{error}");
            assert!(refused.stdout.is_empty(), "{refused:?}");
            assert!(
                error.contains("SSH prompts are disabled by --no-prompt"),
                "{error}"
            );
            assert!(error.contains(need), "{error}");
            assert!(!error.contains("Are you sure"), "{error}");
        }
        assert_eq!(lab.logins(), 5);
        assert_eq!(lab.count("sent"), 0);
    });
}

type Reply = Box<dyn FnMut(&Question) -> Answer + Send>;

#[derive(Clone, Default)]
struct Script {
    replies: Arc<Mutex<VecDeque<Reply>>>,
    asked: Arc<Mutex<Vec<Question>>>,
}

impl Script {
    fn then(self, reply: impl FnMut(&Question) -> Answer + Send + 'static) -> Self {
        self.replies.lock().unwrap().push_back(Box::new(reply));
        self
    }

    fn give(self, answer: &'static str) -> Self {
        self.then(move |_| Answer::Given(Secret::new(answer.into())))
    }

    fn questions(&self) -> Questions {
        Questions::to(self.clone()).through(crate::paneflow_executable().into())
    }

    fn asked(&self) -> Vec<Question> {
        self.asked.lock().unwrap().clone()
    }
}

impl Asker for Script {
    fn ask(&self, question: &Question, _: &dyn Fn() -> bool) -> Answer {
        self.asked.lock().unwrap().push(question.clone());
        let mut reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("an unexpected question: {question:?}"));
        reply(question)
    }
}

#[test]
fn a_host_key_a_passphrase_and_a_password_are_asked_once_for_control_and_terminals() {
    let name = crate::child::name(
        a_host_key_a_passphrase_and_a_password_are_asked_once_for_control_and_terminals,
    );
    with_a_lab(name, |lab| {
        let script = Script::default()
            .give("yes")
            .give(PASSPHRASE)
            .give(PASSWORD);
        let questions = script.questions();
        let link = lab.open("everything", &questions).unwrap();
        questions.settle();
        for _ in 0..3 {
            assert_terminal_round_trip(&link);
        }
        assert_eq!(lab.logins(), 1, "every stream shares one login");
        let asked = script.asked();
        assert_eq!(
            asked.iter().map(|q| q.kind).collect::<Vec<_>>(),
            [
                QuestionKind::Confirm,
                QuestionKind::Secret,
                QuestionKind::Secret
            ]
        );
        assert!(asked[0].text.contains("SHA256:abcdef"), "{asked:?}");
        assert!(asked.iter().all(|q| q.destination == "everything@lab"));
        link.close();
    });
}

#[test]
fn a_wrong_answer_is_asked_again() {
    with_a_lab(crate::child::name(a_wrong_answer_is_asked_again), |lab| {
        let script = Script::default().give("wrong").give(PASSWORD);
        let link = lab.open("password", &script.questions()).unwrap();
        assert_eq!(script.asked().len(), 2);
        link.close();
    });
}

#[test]
fn a_refusal_ends_the_attempt_and_tries_no_other_address() {
    let name = crate::child::name(a_refusal_ends_the_attempt_and_tries_no_other_address);
    with_a_lab(name, |lab| {
        let script = Script::default().then(|_| Answer::Refused);
        let host = paneflow_api::methods::hosts::Host {
            label: "Lab".into(),
            endpoints: vec!["ssh://password@lab".into(), "ssh://busy@lab".into()],
            ..Default::default()
        };
        let home = tempfile::tempdir().unwrap();
        let refused =
            paneflow_host::remote::connect(&host, home.path(), &script.questions(), |endpoint| {
                Link::open(endpoint, LinkHello::new("cli", "test", "1"), |_, _| {})
                    .map_err(|error| error.message)
            })
            .err()
            .unwrap();
        assert!(refused.contains(REFUSED), "{refused}");
        assert_eq!((lab.logins(), script.asked().len()), (1, 1));
        assert_eq!(
            lab.count("empty"),
            0,
            "ssh takes no answer for an empty password and sends it"
        );
    });
}

struct Waiting(std::sync::mpsc::Sender<()>);

impl Asker for Waiting {
    fn ask(&self, _: &Question, canceled: &dyn Fn() -> bool) -> Answer {
        self.0.send(()).unwrap();
        while !canceled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Answer::Refused
    }
}

#[test]
fn a_canceled_dial_ends_while_the_question_is_open() {
    let name = crate::child::name(a_canceled_dial_ends_while_the_question_is_open);
    with_a_lab(name, |lab| {
        let (waiting, asked) = std::sync::mpsc::channel();
        let questions =
            Questions::to(Waiting(waiting)).through(crate::paneflow_executable().into());
        std::thread::scope(|scope| {
            let dial = scope.spawn(|| lab.open("password", &questions).err());
            asked.recv_timeout(SETTLE).unwrap();
            questions.cancel();
            let error = dial.join().unwrap().unwrap();
            assert!(error.contains(paneflow_host::ssh::CANCELED), "{error}");
        });
    });
}

#[test]
fn an_unattended_dial_reports_the_question_and_never_dials_again() {
    let name = crate::child::name(an_unattended_dial_reports_the_question_and_never_dials_again);
    with_a_lab(name, |lab| {
        let questions = Questions::unattended().through(crate::paneflow_executable().into());
        let endpoint = lab.endpoint("password", &questions);
        for _ in 0..3 {
            let error = Link::open(&endpoint, LinkHello::new("cli", "test", "1"), |_, _| {})
                .err()
                .unwrap();
            assert!(error.message.contains(UNATTENDED), "{error}");
        }
        assert!(questions.went_unanswered());
        assert_eq!(lab.logins(), 1);
    });
}

#[test]
fn an_answer_slower_than_the_deadlines_still_connects() {
    let name = crate::child::name(an_answer_slower_than_the_deadlines_still_connects);
    with_a_lab(name, |lab| {
        let slow = Duration::from_secs(12);
        let script = Script::default().give("yes").then(move |_| {
            std::thread::sleep(slow);
            Answer::Given(Secret::new(PASSWORD.into()))
        });
        let link = lab.open("impatient", &script.questions()).unwrap();
        assert_eq!(
            (lab.logins(), script.asked().len(), lab.count("sent")),
            (2, 2, 1),
            "a login too old to trust gives way to a new one, which alone gets the answer"
        );
        link.close();
    });
}

#[test]
fn a_login_cut_after_a_password_asks_again_and_never_replays_it() {
    let name = crate::child::name(a_login_cut_after_a_password_asks_again_and_never_replays_it);
    with_a_lab(name, |lab| {
        let script = Script::default()
            .give("yes")
            .give(PASSWORD)
            .give(PASSWORD)
            .give(PASSWORD);
        lab.open("cutting", &script.questions()).unwrap().close();
        let asked = script.asked();
        assert_eq!((lab.logins(), asked.len(), lab.count("sent")), (3, 4, 3));
        assert_eq!(
            asked.iter().map(|q| q.after_a_cut).collect::<Vec<_>>(),
            [false, false, true, true]
        );
    });
}

#[test]
fn a_host_that_cuts_every_login_gets_one_password_per_answer() {
    let name = crate::child::name(a_host_that_cuts_every_login_gets_one_password_per_answer);
    with_a_lab(name, |lab| {
        let script = Script::default().give("a typo").then(|_| Answer::Refused);
        let error = lab.open("locked", &script.questions()).err().unwrap();
        assert!(error.contains(REFUSED), "{error}");
        assert_eq!((script.asked().len(), lab.count("sent")), (2, 1));
    });
}

#[test]
fn a_login_dropped_by_the_host_is_retried_for_a_few_seconds() {
    let name = crate::child::name(a_login_dropped_by_the_host_is_retried_for_a_few_seconds);
    with_a_lab(name, |lab| {
        let nobody = Script::default().questions();
        lab.open("busy", &nobody).unwrap().close();
        assert_eq!(lab.logins(), 3);
        let error = lab.open("full", &nobody).err().unwrap();
        assert!(error.contains("Connection reset by 192.0.2.1"), "{error}");
        assert!(lab.logins() > 5, "{} logins", lab.logins());
    });
}

#[test]
fn a_host_slow_to_check_each_answer_still_connects() {
    let name = crate::child::name(a_host_slow_to_check_each_answer_still_connects);
    with_a_lab(name, |lab| {
        let script = Script::default().give(PASSWORD).give(PASSWORD);
        lab.open("sluggish", &script.questions()).unwrap().close();
        assert_eq!(script.asked().len(), 2);
    });
}

#[test]
fn a_program_ssh_did_not_start_gets_no_answer() {
    let name = crate::child::name(a_program_ssh_did_not_start_gets_no_answer);
    with_a_lab(name, |lab| {
        let bin = lab.bin.clone();
        let script = Script::default().then(move |_| {
            let endpoint = std::fs::read_to_string(bin.join("askpass")).unwrap();
            let (mut recv, mut send) = Duplex::connect(Path::new(&endpoint), SETTLE)
                .unwrap()
                .split();
            let _ = send.send_all(b"{\"kind\":\"secret\",\"prompt\":\"x\"}\n", SETTLE);
            let mut heard = [0; 64];
            let read = recv.recv(&mut heard, Instant::now() + SETTLE).unwrap_or(0);
            assert_eq!(&heard[..read], b"{\"answer\":null}\n");
            let outsider = Command::new(crate::paneflow_executable())
                .arg("probe@lab's password: ")
                .env(ASKPASS_ENV, &endpoint)
                .output()
                .unwrap();
            assert!(!outsider.status.success() && outsider.stdout.is_empty());
            Answer::Given(Secret::new(PASSWORD.into()))
        });
        lab.open("watched", &script.questions()).unwrap().close();
        assert_eq!(script.asked().len(), 1);
    });
}

#[test]
fn without_a_terminal_the_command_line_says_how_to_answer() {
    let name = crate::child::name(without_a_terminal_the_command_line_says_how_to_answer);
    with_a_lab(name, |lab| {
        let home = configured_home(json!({}));
        let output = command(home.path(), &["-S", "ssh://password@lab", "ls"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && errors.contains("nobody is at a terminal"),
            "{errors}"
        );
        assert_eq!(lab.logins(), 1);
    });
}

#[test]
fn the_command_line_asks_at_the_terminal_and_shows_no_secret() {
    let name = crate::child::name(the_command_line_asks_at_the_terminal_and_shows_no_secret);
    with_a_lab(name, |lab| {
        let home = configured_home(json!({}));
        let terminal = Terminal::running(home.path(), &["-S", "ssh://everything@lab", "ls"]);
        terminal.wait_for("SHA256:abcdef");
        terminal.wait_for("yes/no");
        terminal.press("yes\r");
        terminal.wait_for("passphrase");
        terminal.press("open sésame\r");
        terminal.wait_for("password");
        terminal.press("hunter2\r");
        let (succeeded, shown) = terminal.finish();
        assert!(succeeded, "{shown}");
        assert!(
            shown.contains("SSH connection to everything@lab"),
            "{shown}"
        );
        for secret in [PASSPHRASE, "sésame", PASSWORD] {
            assert!(!shown.contains(secret), "{shown}");
        }
        assert_eq!(lab.logins(), 1);

        let refusing = Terminal::running(home.path(), &["-S", "ssh://password@lab", "ls"]);
        refusing.wait_for("password");
        refusing.press("\u{3}");
        let (succeeded, shown) = refusing.finish();
        assert!(!succeeded && shown.contains("declined"), "{shown}");
        assert_eq!(lab.logins(), 2);
    });
}

#[test]
fn ssh_sends_nothing_when_paneflow_dies_with_a_question_open() {
    let name = crate::child::name(ssh_sends_nothing_when_paneflow_dies_with_a_question_open);
    with_a_lab(name, |lab| {
        let home = configured_home(json!({}));
        let mut terminal = Terminal::running(home.path(), &["-S", "ssh://password@lab", "ls"]);
        terminal.wait_for("password");
        let ssh = std::fs::read_to_string(lab.bin.join("pid")).unwrap();
        let ssh = ssh.parse().unwrap();
        terminal.child.kill().unwrap();
        let until = Instant::now() + SETTLE;
        while paneflow_peer::process_start_time(ssh).is_some() {
            assert!(Instant::now() < until, "ssh outlives Paneflow");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            (lab.count("empty"), lab.count("sent")),
            (0, 0),
            "ssh takes no answer for an empty password and sends it"
        );
    });
}

fn opens_within(endpoint: &Endpoint, timeout: Duration) -> bool {
    use paneflow_wire::client::{Control, Opened, hello};
    let revision = paneflow_api::history::API_REVISION;
    matches!(
        Control::open(endpoint, &hello(revision, revision, None), timeout),
        Ok(Opened::Welcome(_))
    )
}

#[test]
fn a_login_busy_with_an_upload_survives_streams_that_cannot_open_in_time() {
    let name =
        crate::child::name(a_login_busy_with_an_upload_survives_streams_that_cannot_open_in_time);
    with_a_lab(name, |lab| {
        let script = Script::default().give(PASSWORD);
        let endpoint = lab.endpoint("narrow", &script.questions());
        assert!(opens_within(&endpoint, SETTLE));
        std::thread::scope(|scope| {
            let upload = scope.spawn(|| {
                let large = json!({"method": "system.ping", "note": "x".repeat(64 * 1024)});
                paneflow_wire::client::call_once(&endpoint, &large, SETTLE).is_ok()
            });
            std::thread::sleep(Duration::from_secs(1));
            let until = Instant::now() + SETTLE;
            let mut late = 0;
            while !opens_within(&endpoint, Duration::from_secs(2)) {
                assert!(Instant::now() < until, "no stream opens again");
                late += 1;
            }
            assert!(late > 0, "the upload held no stream back");
            assert!(upload.join().unwrap(), "the upload was cut");
        });
        assert_eq!((lab.logins(), script.asked().len()), (1, 1));
    });
}

#[test]
fn a_login_that_stopped_answering_is_replaced() {
    let name = crate::child::name(a_login_that_stopped_answering_is_replaced);
    with_a_lab(name, |lab| {
        let script = Script::default().give(PASSWORD).give(PASSWORD);
        let endpoint = lab.endpoint("freezing", &script.questions());
        assert!(opens_within(&endpoint, SETTLE));
        std::fs::write(lab.bin.join("frozen"), "").unwrap();
        let until = Instant::now() + SETTLE * 2;
        while !opens_within(&endpoint, Duration::from_secs(5)) {
            assert!(Instant::now() < until, "the dead login is kept");
        }
        assert_eq!((lab.logins(), script.asked().len()), (2, 2));
    });
}

pub(crate) struct Terminal {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pty: Option<Box<dyn portable_pty::MasterPty + Send>>,
    input: Arc<Mutex<Box<dyn std::io::Write + Send>>>,
    shown: Arc<Mutex<Vec<u8>>>,
}

impl Terminal {
    pub(crate) fn running(home: &Path, args: &[&str]) -> Self {
        Self::with_path(home, args, &std::env::var_os("PATH").unwrap())
    }

    pub(crate) fn with_path(home: &Path, args: &[&str], path: &std::ffi::OsStr) -> Self {
        let pty = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: 40,
                cols: 600,
                ..Default::default()
            })
            .unwrap();
        let mut program = portable_pty::CommandBuilder::new(crate::paneflow_executable());
        program.args(args);
        program.env(paneflow_home::HOME_ENV, home);
        program.env("RUST_LOG", "trace");
        program.env("PATH", path);
        for key in paneflow_host::env::PANE_CONTEXT_ENV {
            program.env_remove(key);
        }
        let child = pty.slave.spawn_command(program).unwrap();
        drop(pty.slave);
        let mut output = pty.master.try_clone_reader().unwrap();
        let input = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let shown = Arc::new(Mutex::new(Vec::new()));
        let (writer, screen) = (Arc::clone(&input), Arc::clone(&shown));
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(count) = output.read(&mut bytes) {
                if count == 0 {
                    break;
                }
                if bytes[..count].windows(4).any(|query| query == b"\x1b[6n") {
                    let _ = writer.lock().unwrap().write_all(b"\x1b[1;1R");
                }
                screen.lock().unwrap().extend(&bytes[..count]);
            }
        });
        Self {
            child,
            pty: Some(pty.master),
            input,
            shown,
        }
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.shown.lock().unwrap()).into_owned()
    }

    pub(crate) fn wait_for(&self, text: &str) {
        let until = Instant::now() + SETTLE;
        while !self.text().contains(text) {
            assert!(Instant::now() < until, "no {text:?} in {}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub(crate) fn press(&self, keys: &str) {
        let mut input = self.input.lock().unwrap();
        input.write_all(keys.as_bytes()).unwrap();
        input.flush().unwrap();
    }

    pub(crate) fn finish(mut self) -> (bool, String) {
        let until = Instant::now() + SETTLE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= until {
                let _ = self.child.kill();
                panic!("the command never ended, and shows {}", self.text());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(200));
        drop(self.pty.take());
        (status.success(), self.text())
    }
}
