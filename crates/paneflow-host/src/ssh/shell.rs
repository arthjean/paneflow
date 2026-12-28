use std::io::{self, Read, Write};
use std::process::{ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use paneflow_process::{StderrTail, StdioSession};
use paneflow_wire::mux::{PREFACE, Progress};

use super::askpass::AskpassServer;
use super::questions::{LoginQuestions, Questions, lock};
use super::{Greets, Login, REMOTE_COMMAND, Wants, last_words};

pub(super) const NOTICES_A_CUT: [&str; 4] = [
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=4",
];
const CHUNK: usize = 8 * 1024;
const CHUNKS_WAITING: usize = 16;
const LONGEST_LINE: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(50);

pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

struct Reading {
    chunks: Receiver<Vec<u8>>,
    kept: Vec<u8>,
}

impl Reading {
    fn more(&mut self, wait: Duration) -> Result<(), RecvTimeoutError> {
        let chunk = self.chunks.recv_timeout(wait)?;
        self.kept.extend(chunk);
        Ok(())
    }

    fn line(&mut self) -> Option<String> {
        let (end, next) = match self.kept.iter().position(|byte| *byte == b'\n') {
            Some(end) => (end, end + 1),
            None if self.kept.len() > LONGEST_LINE => (LONGEST_LINE, LONGEST_LINE),
            None => return None,
        };
        let line = String::from_utf8_lossy(&self.kept[..end]).into_owned();
        self.kept.drain(..next);
        Some(line)
    }
}

struct Pipe {
    stdin: Mutex<ChildStdin>,
    reading: Mutex<Reading>,
    mark: String,
}

fn send_chunks(mut from: impl Read, to: &SyncSender<Vec<u8>>) {
    let mut chunk = [0; CHUNK];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                if to.send(chunk[..read].to_vec()).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn reader(name: &str, from: impl Read + Send + 'static, to: SyncSender<Vec<u8>>) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || send_chunks(from, &to))
        .map(|_| ())
}

impl Pipe {
    fn open(stdout: ChildStdout, mut stdin: ChildStdin) -> io::Result<Self> {
        let mark = format!("paneflow-{}", uuid::Uuid::new_v4().simple());
        let (chunk, chunks) = sync_channel(CHUNKS_WAITING);
        reader("paneflow-ssh-shell", stdout, chunk)?;
        let greeting = stdin
            .write_all(format!("exec 2>&1; printf '\\n%s\\n' '{mark}'\n").as_bytes())
            .and_then(|()| stdin.flush());
        if let Err(error) = greeting
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            return Err(error);
        }
        Ok(Self {
            stdin: Mutex::new(stdin),
            reading: Mutex::new(Reading {
                chunks,
                kept: Vec::new(),
            }),
            mark,
        })
    }
}

impl Greets for Pipe {
    fn progress(&self, wait: Duration) -> Progress {
        let mut reading = lock(&self.reading);
        let received = reading.more(wait);
        while let Some(line) = reading.line() {
            if line.trim_end() == self.mark {
                return Progress::Ready;
            }
        }
        match received {
            Err(RecvTimeoutError::Disconnected) => Progress::Ended(String::new()),
            Ok(()) | Err(RecvTimeoutError::Timeout) => Progress::Greeting,
        }
    }
}

pub struct RemoteShell {
    pipe: Pipe,
    diagnostics: StderrTail,
    _process: StdioSession,
}

impl RemoteShell {
    pub fn open(address: &str, questions: &Questions, timeout: Duration) -> io::Result<Self> {
        let login = Login::to(address, questions.clone(), Wants::Shell)?;
        let (pipe, process) = login.log_in(timeout, &|stdout, stdin, _: &StderrTail| {
            Pipe::open(stdout, stdin)
        })?;
        Ok(Self {
            pipe,
            diagnostics: process.stderr_tail(),
            _process: process,
        })
    }

    fn cut(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            last_words(&self.diagnostics),
        )
    }

    pub fn run(
        &self,
        script: &str,
        quiet_for: Duration,
        on_line: &mut dyn FnMut(&str),
    ) -> io::Result<i32> {
        let mark = &self.pipe.mark;
        let step = format!("(\n{script}\n) </dev/null\nprintf '\\n%s %s\\n' '{mark}' \"$?\"\n");
        let mut stdin = lock(&self.pipe.stdin);
        stdin
            .write_all(step.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| self.cut())?;
        let mut reading = lock(&self.pipe.reading);
        let mut blank_lines = 0;
        let mut heard = Instant::now();
        loop {
            while let Some(line) = reading.line() {
                let status = line
                    .strip_prefix(mark.as_str())
                    .and_then(|rest| rest.trim().parse().ok());
                if let Some(status) = status {
                    return Ok(status);
                }
                if line.is_empty() {
                    blank_lines += 1;
                    continue;
                }
                for _ in 0..std::mem::take(&mut blank_lines) {
                    on_line("");
                }
                on_line(&line);
            }
            match reading.more(POLL) {
                Ok(()) => heard = Instant::now(),
                Err(RecvTimeoutError::Timeout) if heard.elapsed() < quiet_for => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the host stopped answering",
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.cut()),
            }
        }
    }

    pub fn reaches_paneflow(&self, quiet_for: Duration) -> io::Result<Result<(), String>> {
        let preface = String::from_utf8_lossy(PREFACE);
        let mut greeted = false;
        let mut said = String::new();
        let script = format!("\"${{SHELL:-/bin/sh}}\" -c {}", quoted(REMOTE_COMMAND));
        self.run(&script, quiet_for, &mut |line| {
            if line == preface.trim() {
                greeted = true;
            } else if said.len() < LONGEST_LINE {
                said.push_str(line);
                said.push(' ');
            }
        })?;
        Ok(if greeted { Ok(()) } else { Err(said) })
    }
}

pub fn in_a_terminal(
    address: &str,
    questions: &Questions,
    script: &str,
    on_output: &mut dyn FnMut(&[u8]),
) -> io::Result<ExitStatus> {
    let mut login = Login::to(address, questions.clone(), Wants::Shell)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(script);
    login.args[0] = "-tt".into();
    login.args.pop();
    login.args.push(format!(
        "sh -c 'eval \"$(printf %s {encoded} | base64 -d)\"'"
    ));
    let asked = Arc::new(LoginQuestions::new(
        questions.clone(),
        login.destination.clone(),
    ));
    loop {
        asked.begin_attempt();
        let askpass = AskpassServer::start(Arc::clone(&asked))?;
        let mut command = login.command(&askpass)?;
        command
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        paneflow_process::vet(&mut command)?;
        let mut child = command.spawn()?;
        let _ = askpass.trust(child.id());
        let (chunk, chunks) = sync_channel(CHUNKS_WAITING);
        if let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) {
            reader("paneflow-ssh-output", stdout, chunk.clone())?;
            reader("paneflow-ssh-errors", stderr, chunk)?;
        }
        loop {
            match chunks.recv_timeout(POLL) {
                Ok(chunk) => on_output(&chunk),
                Err(RecvTimeoutError::Timeout) => {
                    if asked.failure().is_some() || asked.wants_a_fresh_login() {
                        let _ = child.kill();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = child.wait()?;
        if let Some(reason) = asked.failure() {
            return Err(io::Error::other(reason));
        }
        if !asked.wants_a_fresh_login() {
            return Ok(status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_text_stays_one_word_whatever_it_holds() {
        assert_eq!(quoted("a b; $(c) `d`"), "'a b; $(c) `d`'");
        assert_eq!(quoted("it's"), r"'it'\''s'");
    }

    #[test]
    fn the_remote_command_names_no_character_a_windows_shell_would_read() {
        assert!(REMOTE_COMMAND.starts_with("paneflow __internal dial-stdio ; "));
        assert!(!REMOTE_COMMAND.contains(['&', '|', '<', '>', '%', '^', '`', '!']));
    }
}
