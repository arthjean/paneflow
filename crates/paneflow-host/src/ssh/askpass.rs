use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use interprocess::local_socket::{Listener, prelude::*};
use paneflow_peer::{LeaderStamp, Lineage, LineageReader, LiveLineage, PeerRead};
use paneflow_wire::Duplex;
use paneflow_wire::transport::{Peer, RecvHalf, is_timeout};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::questions::{LoginQuestions, QuestionKind};

pub const ASKPASS_ENV: &str = "PANEFLOW_SSH_ASKPASS";
const CONTEXT_ENV: &str = "SSH_ASKPASS_PROMPT";
const LOG_LABEL: &str = "paneflow-ssh";
const LINE_LIMIT: usize = 64 * 1024;
const LOCAL_WAIT: Duration = Duration::from_secs(10);
const ANSWER_SLICE: Duration = Duration::from_secs(60);
const LEADER_POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Asked {
    Secret,
    Confirm,
    Message,
}

fn kind_of(context: Option<&str>, prompt: &str) -> Asked {
    match context {
        Some("none") => Asked::Message,
        Some("confirm") => Asked::Confirm,
        _ if prompt.contains("(yes/no") || prompt.contains("Please type 'yes'") => Asked::Confirm,
        _ => Asked::Secret,
    }
}

#[derive(Serialize, Deserialize)]
struct Ask {
    kind: Asked,
    prompt: String,
}

#[derive(Serialize, Deserialize)]
struct Told {
    answer: Option<Zeroizing<String>>,
}

fn read_line(recv: &mut RecvHalf, ended: &dyn Fn() -> bool) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut line = Zeroizing::new(Vec::with_capacity(LINE_LIMIT));
    let mut byte = Zeroizing::new([0]);
    loop {
        match recv.recv(&mut *byte, Instant::now() + ANSWER_SLICE) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) if byte[0] == b'\n' => return Ok(line),
            Ok(_) if line.len() < LINE_LIMIT => line.push(byte[0]),
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if is_timeout(&error) && !ended() => {}
            Err(error) => return Err(error),
        }
    }
}

fn line_of(message: &impl Serialize) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut line = Zeroizing::new(Vec::with_capacity(LINE_LIMIT));
    serde_json::to_writer(&mut *line, message)?;
    line.push(b'\n');
    Ok(line)
}

pub fn askpass(args: &[std::ffi::OsString]) -> Option<i32> {
    let prompt = requested(args)?;
    let Some(endpoint) = std::env::var_os(ASKPASS_ENV) else {
        report("only ssh, started by Paneflow, runs this command");
        return Some(1);
    };
    let asking = AskingProcess::current();
    let answered = run(Path::new(&endpoint), &prompt).unwrap_or_else(|error| {
        asking.end();
        report(&error.to_string());
        false
    });
    Some(i32::from(!answered))
}

fn report(problem: &str) {
    let _ = writeln!(io::stderr(), "paneflow: {problem}");
}

#[cfg(unix)]
struct AskingProcess(libc::pid_t);

#[cfg(unix)]
impl AskingProcess {
    fn current() -> Self {
        Self(unsafe { libc::getppid() })
    }

    fn end(&self) {
        if self.0 > 1 && unsafe { libc::getppid() } == self.0 {
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }
}

#[cfg(not(unix))]
struct AskingProcess;

#[cfg(not(unix))]
impl AskingProcess {
    const fn current() -> Self {
        Self
    }

    const fn end(&self) {}
}

fn requested(args: &[std::ffi::OsString]) -> Option<String> {
    let prompt = match args {
        [_, internal, askpass, end, prompt]
            if internal == "__internal" && askpass == "askpass" && end == "--" =>
        {
            prompt
        }
        [_, prompt] if std::env::var_os(ASKPASS_ENV).is_some() => prompt,
        _ => return None,
    };
    Some(prompt.to_string_lossy().into_owned())
}

fn run(endpoint: &Path, prompt: &str) -> io::Result<bool> {
    let context = std::env::var(CONTEXT_ENV).ok();
    let kind = kind_of(context.as_deref(), prompt);
    let (mut recv, mut send) = Duplex::connect(endpoint, LOCAL_WAIT)?.split();
    send.send_all(
        &line_of(&Ask {
            kind,
            prompt: prompt.to_owned(),
        })?,
        LOCAL_WAIT,
    )?;
    let told: Told = serde_json::from_slice(&read_line(&mut recv, &|| false)?)?;
    let Some(answer) = told.answer else {
        return Ok(false);
    };
    let mut output = io::stdout().lock();
    output.write_all(answer.as_bytes())?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(true)
}

struct Shared {
    questions: Arc<LoginQuestions>,
    ssh: OnceLock<LeaderStamp>,
    ended: AtomicBool,
}

impl Shared {
    fn has_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    fn comes_from_ssh(&self, peer: &Peer) -> Result<(), String> {
        let caller = match read_peer(peer) {
            Some(PeerRead::Identified(caller)) => caller,
            Some(PeerRead::Unverified { reason }) => return Err(reason),
            None => return Err("the caller is not a local process".into()),
        };
        let known_by = Instant::now() + LOCAL_WAIT;
        let ssh = loop {
            match self.ssh.get() {
                Some(ssh) => break *ssh,
                None if self.has_ended() || Instant::now() >= known_by => {
                    return Err("ssh has ended".into());
                }
                None => std::thread::sleep(LEADER_POLL),
            }
        };
        match LiveLineage.lineage(caller.pid(), caller.started_at(), ssh) {
            Lineage::ToLeader(_) => Ok(()),
            Lineage::Broken { reason } => Err(reason),
        }
    }

    fn answer(&self, duplex: Duplex) -> io::Result<()> {
        let (mut recv, mut send) = duplex.split();
        let ask: Ask = serde_json::from_slice(&read_line(&mut recv, &|| self.has_ended())?)?;
        if let Err(reason) = self.comes_from_ssh(&send.peer()) {
            log::warn!(
                "{LOG_LABEL}: refused a question that did not come from the ssh it started: {reason}"
            );
            return send.send_all(&line_of(&Told { answer: None })?, LOCAL_WAIT);
        }
        let ended = || self.has_ended();
        let answer = match ask.kind {
            Asked::Secret => self
                .questions
                .answer(QuestionKind::Secret, &ask.prompt, &ended),
            Asked::Confirm => self
                .questions
                .answer(QuestionKind::Confirm, &ask.prompt, &ended),
            Asked::Message => return read_line(&mut recv, &ended).map(drop),
        };
        let Some(answer) = answer else {
            while !self.has_ended() {
                std::thread::sleep(LEADER_POLL);
            }
            return Ok(());
        };
        let told = Told {
            answer: Some(Zeroizing::new(answer.expose().to_owned())),
        };
        send.send_all(&line_of(&told)?, LOCAL_WAIT)?;
        let _ = recv.recv(&mut [0], Instant::now() + LOCAL_WAIT);
        Ok(())
    }
}

#[cfg(windows)]
fn read_peer(peer: &Peer) -> Option<PeerRead> {
    peer.with_pipe_handle(paneflow_peer::read_pipe_peer)
}

#[cfg(unix)]
fn read_peer(peer: &Peer) -> Option<PeerRead> {
    peer.socket_fd().map(paneflow_peer::read_unix_peer)
}

pub(super) struct AskpassServer {
    endpoint: PathBuf,
    shared: Arc<Shared>,
}

fn private_endpoint() -> io::Result<PathBuf> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let name = format!("paneflow-ask-{:032x}", u128::from_ne_bytes(random));
    #[cfg(windows)]
    return Ok(PathBuf::from(format!(r"\\.\pipe\{name}")));
    #[cfg(unix)]
    return Ok(paneflow_home::runtime_dir().join(format!("{name}.sock")));
}

impl AskpassServer {
    pub(super) fn start(questions: Arc<LoginQuestions>) -> io::Result<Self> {
        let endpoint = private_endpoint()?;
        let listener = crate::server::bind_owner_only(&endpoint, LOG_LABEL)?;
        let shared = Arc::new(Shared {
            questions,
            ssh: OnceLock::new(),
            ended: AtomicBool::new(false),
        });
        let serving = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("paneflow-ssh-ask".into())
            .spawn(move || serve(&listener, &serving))?;
        Ok(Self { endpoint, shared })
    }

    pub(super) fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub(super) fn trust(&self, pid: u32) -> io::Result<()> {
        let started_at = paneflow_peer::process_start_time(pid)
            .ok_or_else(|| io::Error::other("ssh ended as soon as it started"))?;
        let _ = self.shared.ssh.set(LeaderStamp { pid, started_at });
        Ok(())
    }
}

fn serve(listener: &Listener, shared: &Arc<Shared>) {
    loop {
        let accepted = listener.accept();
        if shared.has_ended() {
            return;
        }
        let duplex = match accepted.and_then(|stream| Duplex::accepted(stream, Vec::new())) {
            Ok(duplex) => duplex,
            Err(error) => {
                log::warn!("{LOG_LABEL}: cannot take a question of ssh: {error}");
                std::thread::sleep(LEADER_POLL);
                continue;
            }
        };
        let shared = Arc::clone(shared);
        let answering = std::thread::Builder::new()
            .name("paneflow-ssh-answer".into())
            .spawn(move || {
                if let Err(error) = shared.answer(duplex) {
                    log::debug!("{LOG_LABEL}: ssh left before its answer: {error}");
                }
            });
        if let Err(error) = answering {
            log::warn!("{LOG_LABEL}: cannot answer ssh: {error}");
        }
    }
}

impl Drop for AskpassServer {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::Release);
        let _ = Duplex::connect(&self.endpoint, LOCAL_WAIT);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_says_or_words_what_it_asks_for() {
        for (context, prompt, expected) in [
            (None, "Enter passphrase for key '/k': ", Asked::Secret),
            (None, "(me@lab) Verification code: ", Asked::Secret),
            (
                None,
                "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
                Asked::Confirm,
            ),
            (
                None,
                "Please type 'yes', 'no' or the fingerprint: ",
                Asked::Confirm,
            ),
            (Some("confirm"), "Allow use of key /k?", Asked::Confirm),
            (
                Some("none"),
                "Confirm user presence for key",
                Asked::Message,
            ),
        ] {
            assert_eq!(kind_of(context, prompt), expected, "{prompt}");
        }
    }
}
