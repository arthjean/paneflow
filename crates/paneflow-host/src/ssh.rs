mod askpass;
mod questions;
mod shell;

use std::io;
use std::process::{ChildStdin, ChildStdout, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_process::{StderrTail, StdioSession, spawn_stdio_session};
use paneflow_wire::Endpoint;
use paneflow_wire::mux::{Mux, MuxStream, Progress};
use paneflow_wire::transport::RemoteStream;

pub use askpass::{ASKPASS_ENV, askpass};
pub use questions::{
    Answer, Asker, CANCELED, CUT, Question, QuestionKind, Questions, REFUSED, Secret, Stop,
    UNATTENDED,
};

pub use shell::{RemoteShell, in_a_terminal, quoted};

use askpass::AskpassServer;
use questions::{LoginQuestions, lock};

pub const REMOTE_COMMAND: &str = r#"paneflow __internal dial-stdio ; sh -c 'if test -n "$(command -v paneflow)"; then exit 1; fi; exec "$HOME/.local/bin/paneflow" __internal dial-stdio'"#;
const NOT_INSTALLED: i32 = 127;
const SSH_FAILED: i32 = 255;
const PROGRESS_SLICE: Duration = Duration::from_millis(50);
const EXIT_WAIT: Duration = Duration::from_secs(2);
const DIAGNOSTIC_LINES: usize = 12;
const RETRY_DROPPED_LOGINS_FOR: Duration = Duration::from_secs(5);
const SILENT_LOGIN_IS_DEAD_AFTER: Duration = Duration::from_secs(25);
const STOPPED_ANSWERING: &str = "ssh: the host stopped answering";
const HUNG_UP: &str = "ssh: no server on the list has this address any more";
const FIRST_RETRY: Duration = Duration::from_millis(250);
const LONGEST_RETRY: Duration = Duration::from_secs(1);

struct Session {
    mux: Mux,
    _process: Mutex<StdioSession>,
}

impl Session {
    fn outlives(&self, error: &io::Error) -> bool {
        match error.kind() {
            io::ErrorKind::ConnectionRefused => true,
            io::ErrorKind::TimedOut => self.mux.silence() < SILENT_LOGIN_IS_DEAD_AFTER,
            _ => false,
        }
    }
}

struct SessionStream {
    stream: MuxStream,
    _session: Arc<Session>,
}

impl RemoteStream for SessionStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.stream.recv(buffer, timeout)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.stream.send_all(payload, timeout)
    }

    fn send_while(
        &self,
        payload: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        self.stream.send_while(payload, timeout, waits_longer)
    }

    fn break_off(&self) {
        self.stream.break_off();
    }
}

trait Greets {
    fn progress(&self, wait: Duration) -> Progress;
}

impl Greets for Mux {
    fn progress(&self, wait: Duration) -> Progress {
        Self::progress(self, wait)
    }
}

type Greet<'a, T> = &'a dyn Fn(ChildStdout, ChildStdin, &StderrTail) -> io::Result<T>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wants {
    Paneflow,
    Shell,
}

struct Login {
    args: Vec<String>,
    wants: Wants,
    address: String,
    destination: String,
    port: Option<String>,
    hint: String,
    questions: Questions,
    session: Mutex<Option<Arc<Session>>>,
    needs_an_answer: Mutex<Option<(usize, String)>>,
    hung_up: AtomicBool,
}

enum Attempt<T> {
    Ready(T, StdioSession),
    TooOld,
    Dropped(io::Error),
    Failed(io::Error),
}

pub fn endpoint(address: &str, questions: Questions) -> io::Result<Endpoint> {
    let login = Arc::new(Login::to(address, questions, Wants::Paneflow)?);
    let hanging_up = Arc::clone(&login);
    let port = login.port.as_deref().unwrap_or_default();
    let destination = format!("ssh://{}:{port}", login.destination);
    let endpoint = Endpoint::remote_at(&destination, "paneflow", move |timeout| {
        login.stream(timeout)
    })?;
    Ok(endpoint.hung_up_by(move || hanging_up.hang_up()))
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "ssh: timed out")
}

impl Login {
    fn to(address: &str, questions: Questions, wants: Wants) -> io::Result<Self> {
        let target = paneflow_api::methods::hosts::ssh_address(address).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid SSH server address")
        })?;
        let mut args = vec!["-T".to_owned()];
        let mut hint = "ssh".to_owned();
        if let Some(port) = target.port {
            args.extend(["-p".into(), port.into()]);
            hint.push_str(&format!(" -p {port}"));
        }
        hint.push_str(&format!(" {}", target.destination));
        let command = match wants {
            Wants::Paneflow => REMOTE_COMMAND,
            Wants::Shell => {
                args.extend(shell::NOTICES_A_CUT.map(String::from));
                "sh"
            }
        };
        args.extend(["--".into(), target.destination.clone(), command.into()]);
        Ok(Self {
            args,
            wants,
            address: address.to_owned(),
            port: target.port.map(str::to_owned),
            destination: target.destination,
            hint,
            questions,
            session: Mutex::default(),
            needs_an_answer: Mutex::default(),
            hung_up: AtomicBool::new(false),
        })
    }

    fn stream(&self, timeout: Duration) -> io::Result<SessionStream> {
        let mut current = lock(&self.session);
        if let Some(session) = current.clone() {
            drop(current);
            match open(&session, timeout) {
                Err(error) if !session.outlives(&error) => {
                    session.mux.give_up(STOPPED_ANSWERING);
                }
                opened => return opened,
            }
            current = lock(&self.session);
            if current
                .as_ref()
                .is_some_and(|now| Arc::ptr_eq(now, &session))
            {
                *current = None;
            }
        }
        if let Some(session) = current.as_ref() {
            return open(session, timeout);
        }
        if self.hung_up.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, HUNG_UP));
        }
        let (mux, process) = self.log_in(timeout, &dial_mux)?;
        let session = Arc::new(Session {
            mux,
            _process: Mutex::new(process),
        });
        *current = Some(Arc::clone(&session));
        drop(current);
        open(&session, timeout)
    }

    fn hang_up(&self) {
        self.hung_up.store(true, Ordering::Release);
        if let Some(session) = lock(&self.session).take() {
            session.mux.give_up(HUNG_UP);
        }
    }

    fn log_in<T: Greets>(
        &self,
        timeout: Duration,
        greet: Greet<'_, T>,
    ) -> io::Result<(T, StdioSession)> {
        let serial = self.questions.reconnect_serial();
        if let Some((blocked, reason)) = lock(&self.needs_an_answer).as_ref()
            && *blocked == serial
        {
            return Err(io::Error::other(reason.clone()));
        }
        let questions = Arc::new(LoginQuestions::new(
            self.questions.clone(),
            self.destination.clone(),
        ));
        let mut first_drop = None;
        let mut pause = FIRST_RETRY;
        loop {
            let error = match self.attempt(&questions, timeout, greet) {
                Attempt::Ready(greeted, process) => return Ok((greeted, process)),
                Attempt::TooOld => continue,
                Attempt::Dropped(error) => error,
                Attempt::Failed(error) => {
                    if self.questions.stopped().is_none() {
                        *lock(&self.needs_an_answer) =
                            questions.failure().map(|reason| (serial, reason));
                    }
                    return Err(error);
                }
            };
            if questions.gave_a_secret_in_this_attempt() {
                first_drop = None;
                pause = FIRST_RETRY;
                continue;
            }
            let with_the_user = questions.time_with_the_user();
            let (dropped_at, asked_before) =
                *first_drop.get_or_insert_with(|| (Instant::now(), with_the_user));
            let tried_for = dropped_at
                .elapsed()
                .saturating_sub(with_the_user.saturating_sub(asked_before));
            if tried_for + pause > RETRY_DROPPED_LOGINS_FOR {
                return Err(error);
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_RETRY);
        }
    }

    fn command(&self, askpass: &AskpassServer) -> io::Result<Command> {
        let mut command = Command::new("ssh");
        command
            .args(&self.args)
            .env("SSH_ASKPASS", self.questions.askpass()?)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ASKPASS_ENV, askpass.endpoint());
        if cfg!(windows) && std::env::var_os("DISPLAY").is_none() {
            command.env("DISPLAY", "paneflow");
        }
        if let Some(socket) = paneflow_config::loader::load_config()
            .ssh
            .custom_agent_socket()
        {
            command.env("SSH_AUTH_SOCK", socket);
        }
        Ok(command)
    }

    fn attempt<T: Greets>(
        &self,
        questions: &Arc<LoginQuestions>,
        timeout: Duration,
        greet: Greet<'_, T>,
    ) -> Attempt<T> {
        questions.begin_attempt();
        if let Some(reason) = questions.failure() {
            return Attempt::Failed(io::Error::other(reason));
        }
        match self.dial(questions, timeout, greet) {
            Ok(attempt) => attempt,
            Err(error) => Attempt::Failed(io::Error::new(
                error.kind(),
                format!("ssh: cannot run ssh: {error}"),
            )),
        }
    }

    fn dial<T: Greets>(
        &self,
        questions: &Arc<LoginQuestions>,
        timeout: Duration,
        greet: Greet<'_, T>,
    ) -> io::Result<Attempt<T>> {
        let askpass = AskpassServer::start(Arc::clone(questions))?;
        let mut process = spawn_stdio_session(self.command(&askpass)?).map_err(io::Error::other)?;
        let missing = || io::Error::other("its pipes are missing");
        let pid = process.id().ok_or_else(missing)?;
        let stdin = process.take_stdin().ok_or_else(missing)?;
        let stdout = process.take_stdout().ok_or_else(missing)?;
        let _ = askpass.trust(pid);
        let diagnostics = process.stderr_tail();
        let greeted = greet(stdout, stdin, &diagnostics)?;
        let started = Instant::now();
        loop {
            let progress = greeted.progress(PROGRESS_SLICE);
            if progress == Progress::Ready {
                return Ok(Attempt::Ready(greeted, process));
            }
            if let Some(reason) = questions.failure() {
                process.kill();
                return Ok(Attempt::Failed(io::Error::other(reason)));
            }
            if questions.wants_a_fresh_login() {
                process.kill();
                return Ok(Attempt::TooOld);
            }
            if progress != Progress::Greeting {
                break;
            }
            if questions.host_is_too_slow(started, timeout) {
                process.kill();
                return Ok(Attempt::Failed(timed_out()));
            }
        }
        let status = process.wait_for_exit(EXIT_WAIT);
        process.kill();
        diagnostics.wait_closed(EXIT_WAIT);
        let lines = printed(&diagnostics);
        let error = self.failure(status, &lines.join(" "));
        Ok(
            if was_dropped_before_login(&lines, questions.asked_in_this_attempt()) {
                Attempt::Dropped(error)
            } else {
                Attempt::Failed(error)
            },
        )
    }

    fn failure(&self, status: Option<ExitStatus>, detail: &str) -> io::Error {
        let code = status.and_then(|status| status.code());
        if self.wants == Wants::Paneflow && code == Some(NOT_INSTALLED) {
            self.questions.note_missing(&self.address);
            return io::Error::other(format!(
                "ssh: Paneflow is not installed on the host. Install it with `paneflow server install {}`. {detail}",
                self.address
            ));
        }
        if self.wants == Wants::Shell && code.is_some_and(|code| code != SSH_FAILED) {
            return io::Error::new(
                io::ErrorKind::Unsupported,
                format!("this account has no Unix shell there. {detail}"),
            );
        }
        let status = status.map_or_else(String::new, |status| format!(" ({status})"));
        let failure = format!("ssh: {detail}{status}.");
        io::Error::other(if needs_a_login_by_hand(detail) {
            format!("{failure} Run `{}` once in a terminal.", self.hint)
        } else {
            failure
        })
    }
}

fn dial_mux(stdout: ChildStdout, stdin: ChildStdin, diagnostics: &StderrTail) -> io::Result<Mux> {
    let diagnostics = diagnostics.clone();
    Mux::dial(stdout, stdin, move || last_words(&diagnostics))
}

fn last_words(diagnostics: &StderrTail) -> String {
    diagnostics.wait_closed(EXIT_WAIT);
    let detail = printed(diagnostics).join(" ");
    if detail.is_empty() {
        "ssh: the connection ended".into()
    } else {
        format!("ssh: {detail}")
    }
}

fn open(session: &Arc<Session>, timeout: Duration) -> io::Result<SessionStream> {
    Ok(SessionStream {
        stream: session.mux.open(timeout)?,
        _session: Arc::clone(session),
    })
}

fn printed(diagnostics: &StderrTail) -> Vec<String> {
    diagnostics
        .last_lines(DIAGNOSTIC_LINES)
        .iter()
        .map(|line| {
            line.chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .filter(|line| !line.is_empty())
        .collect()
}

fn needs_a_login_by_hand(detail: &str) -> bool {
    [
        "Permission denied (",
        "Too many authentication failures",
        "Host key verification failed",
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
        "host key is known for",
    ]
    .iter()
    .any(|refusal| detail.contains(refusal))
}

fn was_dropped_before_login(lines: &[String], asked: bool) -> bool {
    lines.iter().any(|line| {
        let host = ["Connection closed by ", "Connection reset by "]
            .into_iter()
            .find_map(|cut| line.split_once(cut))
            .and_then(|(_, rest)| rest.split_once(" port "))
            .map(|(host, _)| host);
        host.is_some_and(|host| host != "UNKNOWN" || asked)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unambiguous_ssh_destinations_reach_the_process() {
        let endpoint = |target: &str| endpoint(&format!("ssh://{target}"), Questions::unattended());
        for target in [
            "-V",
            "a@-V",
            "-oProxyCommand=x@y",
            "a@b@c",
            "a;`b",
            "a!b",
            "a$(b)",
            "a%00",
            "a:0",
            "a:+22",
            "a b",
            "a\nb",
            "a:",
            "a:22/x",
            "::1",
            "[::1]:65536",
        ] {
            assert!(endpoint(target).is_err(), "{target}");
        }
        for target in ["a", "a@b", "a@host-2:22", "a@[::1]:2222"] {
            assert!(endpoint(target).is_ok(), "{target}");
        }
    }

    #[test]
    fn only_a_refused_login_is_told_to_be_tried_by_hand() {
        for refused in [
            "dev@lab: Permission denied (publickey,password).",
            "Host key verification failed.",
        ] {
            assert!(needs_a_login_by_hand(refused), "{refused}");
        }
        for other in [
            "ssh: connect to host lab port 22: Connection refused",
            "ssh: Could not resolve hostname lab: Name or service not known",
            "paneflow: no server is running at /run/paneflow",
            "paneflow: Permission denied",
        ] {
            assert!(!needs_a_login_by_hand(other), "{other}");
        }
    }

    #[test]
    fn a_login_cut_by_the_host_is_told_from_a_refused_one() {
        let dropped = |line: &str, asked| was_dropped_before_login(&[line.to_owned()], asked);
        for line in [
            "Connection closed by 192.0.2.1 port 22",
            "Connection reset by ::1 port 2222",
            "kex_exchange_identification: Connection closed by lab port 22",
        ] {
            assert!(dropped(line, false), "{line}");
        }
        for line in [
            "Permission denied (publickey,password).",
            "Host key verification failed.",
            "ssh: connect to host lab port 22: Connection refused",
            "Connection closed by UNKNOWN port 65535",
        ] {
            assert!(!dropped(line, false), "{line}");
        }
        assert!(dropped("Connection closed by UNKNOWN port 65535", true));
    }
}
