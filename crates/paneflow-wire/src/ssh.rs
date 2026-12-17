use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::Endpoint;
use crate::transport::RemoteStream;

impl Endpoint {
    pub fn ssh(address: &str) -> io::Result<Self> {
        let target = paneflow_api::methods::hosts::ssh_address(address).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid SSH server address")
        })?;
        let mut args = vec!["-T".to_owned(), "-oBatchMode=yes".to_owned()];
        let mut hint = "ssh".to_owned();
        if let Some(port) = target.port {
            args.extend(["-p".into(), port.into()]);
            hint.push_str(&format!(" -p {port}"));
        }
        hint.push_str(&format!(" {}", target.destination));
        args.extend([
            "--".into(),
            target.destination,
            "paneflow __internal dial-stdio".into(),
        ]);
        Self::remote("paneflow", move |_| {
            let mut command = Command::new("ssh");
            command.args(&args);
            Process::start(command, &hint)
        })
    }
}

struct Input {
    chunks: Receiver<io::Result<Vec<u8>>>,
    pending: std::io::Cursor<Vec<u8>>,
}

type WriteRequest = (Vec<u8>, SyncSender<io::Result<()>>);

struct Process {
    child: Mutex<Child>,
    input: Mutex<Input>,
    output: SyncSender<WriteRequest>,
    diagnostics: Mutex<Receiver<String>>,
    hint: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "ssh: timed out")
}

impl Process {
    fn start(mut command: Command, hint: &str) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| io::Error::other(format!("ssh: cannot run ssh: {error}")))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("ssh: missing stdout"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("ssh: missing stdin"))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("ssh: missing stderr"))?;
        let (data, chunks) = sync_channel(2);
        let (output, writes) = sync_channel::<WriteRequest>(1);
        let (detail, diagnostics) = sync_channel(1);
        let process = Self {
            child: Mutex::new(child),
            input: Mutex::new(Input {
                chunks,
                pending: io::Cursor::default(),
            }),
            output,
            diagnostics: Mutex::new(diagnostics),
            hint: hint.into(),
        };
        thread::Builder::new().spawn(move || {
            let mut bytes = vec![0; 65536];
            loop {
                match stdout.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(count) => {
                        if data.send(Ok(bytes[..count].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = data.send(Err(error));
                        break;
                    }
                }
            }
        })?;
        thread::Builder::new().spawn(move || {
            for (payload, done) in writes {
                if done.send(stdin.write_all(&payload)).is_err() {
                    break;
                }
            }
        })?;
        thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            let mut buffer = [0; 8192];
            while let Ok(count) = stderr.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                bytes.extend_from_slice(&buffer[..count]);
                bytes.drain(..bytes.len().saturating_sub(buffer.len()));
            }
            bytes.retain(|b| !b.is_ascii_control() || b.is_ascii_whitespace());
            let _ = detail.send(
                String::from_utf8_lossy(&bytes)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        })?;
        Ok(process)
    }

    fn finish(&self, deadline: Instant) -> io::Result<usize> {
        let status = loop {
            if let Some(status) = lock(&self.child).try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                return Err(timeout());
            }
            thread::sleep(Duration::from_millis(5));
        };
        if status.success() {
            return Ok(0);
        }
        let detail = lock(&self.diagnostics)
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_default();
        if status.code() == Some(127) {
            return Err(io::Error::other(format!(
                "ssh: Paneflow is not installed on the host. {detail}"
            )));
        }
        Err(io::Error::other(format!(
            "ssh: {detail} ({status}). Run `{}` once in a terminal.",
            self.hint
        )))
    }
}

impl RemoteStream for Process {
    fn recv(&self, buffer: &mut [u8], wait: Duration) -> io::Result<usize> {
        let deadline = Instant::now() + wait;
        let mut input = lock(&self.input);
        if input.pending.position() == input.pending.get_ref().len() as u64 {
            match input.chunks.recv_timeout(wait) {
                Ok(chunk) => input.pending = io::Cursor::new(chunk?),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(timeout()),
                Err(_) => return self.finish(deadline),
            }
        }
        input.pending.read(buffer)
    }

    fn send_all(&self, payload: &[u8], wait: Duration) -> io::Result<()> {
        let deadline = Instant::now() + wait;
        let (done, result) = sync_channel(1);
        if self.output.try_send((payload.to_vec(), done)).is_ok() {
            match result.recv_timeout(wait) {
                Ok(Ok(())) => return Ok(()),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    self.break_off();
                    return Err(timeout());
                }
                _ => {}
            }
        }
        self.finish(deadline)?;
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "ssh: stdin closed",
        ))
    }

    fn break_off(&self) {
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.break_off();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unambiguous_ssh_destinations_reach_the_process() {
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
            assert!(
                Endpoint::ssh(&format!("ssh://{target}")).is_err(),
                "{target}"
            );
        }
        for target in ["a", "a@b", "a@host-2:22", "a@[::1]:2222"] {
            assert!(
                Endpoint::ssh(&format!("ssh://{target}")).is_ok(),
                "{target}"
            );
        }
    }
}
