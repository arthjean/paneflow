use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use paneflow_browser_proto::{
    CommandError, FrameError, Hello, HostMessage, Outcome, READY_LINE, Refusal, Welcome,
    WindowMessage, read_message, write_message,
};

use crate::shm::SharedHandle;
use crate::ui::{dispatch, on_ui};

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;

#[cfg(windows)]
type Stream = paneflow_browser_proto::pipe::PipeStream;

#[cfg(unix)]
const PARENT_CONNECT_DEADLINE: Duration = Duration::from_secs(60);
const HELLO_DEADLINE: Duration = Duration::from_secs(30);

pub struct Accepted {
    stream: Stream,
    pub hello: Hello,
}

pub struct Outbound {
    pub message: HostMessage,
    pub fds: Vec<SharedHandle>,
}

impl From<HostMessage> for Outbound {
    fn from(message: HostMessage) -> Self {
        Self {
            message,
            fds: Vec::new(),
        }
    }
}

pub struct Running {
    pub out: Sender<Outbound>,
    writer: JoinHandle<()>,
    stream: Stream,
    engine_running: Arc<AtomicBool>,
}

impl Running {
    pub fn stop_reading(&self) {
        self.engine_running.store(false, Ordering::SeqCst);
        shutdown_read(&self.stream);
    }

    pub fn finish(self) {
        self.stop_reading();
        drop(self.out);
        let _ = self.writer.join();
        shutdown(&self.stream);
    }
}

fn announce_ready() {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{READY_LINE}");
    let _ = stdout.flush();
}

fn read_hello(mut stream: Stream) -> Result<Accepted, String> {
    let _ = set_read_timeout(&stream, Some(HELLO_DEADLINE));
    let hello = match read_message::<WindowMessage, _>(&mut stream) {
        Ok(WindowMessage::Hello(hello)) => hello,
        Ok(WindowMessage::Request { .. }) => {
            return Err("the window sent a request before its hello".to_string());
        }
        Err(error) => return Err(format!("the window's hello failed: {error}")),
    };
    let _ = set_read_timeout(&stream, None);
    Ok(Accepted { stream, hello })
}

#[cfg(windows)]
pub fn accept_parent(endpoint: &Path) -> Result<Accepted, String> {
    let stream = paneflow_browser_proto::pipe::connect(endpoint)
        .map_err(|error| format!("cannot reach the window at {}: {error}", endpoint.display()))?;
    let parent = paneflow_peer::parent_process().map(|(pid, _)| pid);
    let server = stream.server_process_id().map_err(|error| {
        format!(
            "cannot identify the process serving {}: {error}",
            endpoint.display()
        )
    })?;
    if parent != Some(server) {
        stream.shutdown();
        return Err(format!(
            "{} is served by process {server}, not by the window that started this host",
            endpoint.display()
        ));
    }
    announce_ready();
    read_hello(stream)
}

#[cfg(windows)]
fn set_read_timeout(stream: &Stream, timeout: Option<Duration>) -> std::io::Result<()> {
    stream.set_read_timeout(timeout)
}

#[cfg(windows)]
fn shutdown_read(stream: &Stream) {
    stream.shutdown();
}

#[cfg(windows)]
fn shutdown(stream: &Stream) {
    stream.shutdown();
}

#[cfg(unix)]
fn set_read_timeout(stream: &Stream, timeout: Option<Duration>) -> std::io::Result<()> {
    stream.set_read_timeout(timeout)
}

#[cfg(unix)]
fn shutdown_read(stream: &Stream) {
    let _ = stream.shutdown(std::net::Shutdown::Read);
}

#[cfg(unix)]
fn shutdown(stream: &Stream) {
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

#[cfg(unix)]
pub fn accept_parent(endpoint: &Path) -> Result<Accepted, String> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    if endpoint.exists() {
        std::fs::remove_file(endpoint)
            .map_err(|error| format!("cannot replace {}: {error}", endpoint.display()))?;
    }
    let listener = UnixListener::bind(endpoint)
        .map_err(|error| format!("cannot listen on {}: {error}", endpoint.display()))?;
    let _ = std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600));
    let parent = std::os::unix::process::parent_id();

    let connected = Arc::new(AtomicBool::new(false));
    let watchdog_flag = Arc::clone(&connected);
    let watched = endpoint.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("parent-watchdog".into())
        .spawn(move || {
            std::thread::sleep(PARENT_CONNECT_DEADLINE);
            if !watchdog_flag.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&watched);
                eprintln!("paneflow-browser-host: the parent window never connected");
                std::process::exit(2);
            }
        });

    announce_ready();

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let peer = paneflow_peer::read_unix_peer(stream.as_fd());
        let is_parent = peer
            .identity()
            .is_some_and(|identity| identity.pid() == parent);
        if !is_parent {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            continue;
        }
        connected.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(endpoint);
        return read_hello(stream);
    }
    Err("the endpoint stopped accepting connections".to_string())
}

pub fn refuse(accepted: &mut Accepted, refusal: Refusal) {
    let _ = write_message(&mut accepted.stream, &HostMessage::Refused(refusal));
    shutdown(&accepted.stream);
}

pub fn start(
    mut accepted: Accepted,
    sandbox: bool,
    gpu: paneflow_browser_proto::GpuSupport,
) -> Result<Running, String> {
    let welcome = HostMessage::Welcome(Welcome {
        protocol_version: paneflow_browser_proto::PROTOCOL_VERSION,
        host_pid: std::process::id(),
        engine: crate::app::engine_version(),
        sandbox,
        gpu,
    });
    write_message(&mut accepted.stream, &welcome)
        .map_err(|error| format!("cannot welcome the window: {error}"))?;

    let mut write_half = accepted
        .stream
        .try_clone()
        .map_err(|error| format!("cannot split the connection: {error}"))?;
    let mut read_half = accepted
        .stream
        .try_clone()
        .map_err(|error| format!("cannot split the connection: {error}"))?;

    let (out, outgoing) = mpsc::channel::<Outbound>();
    let writer = std::thread::Builder::new()
        .name("protocol-writer".into())
        .spawn(move || {
            for outbound in outgoing {
                let sent = if outbound.fds.is_empty() {
                    send(&mut write_half, outbound.message)
                } else {
                    send_with_fds(&mut write_half, &outbound.message, &outbound.fds)
                };
                if sent.is_err() {
                    break;
                }
            }
        })
        .map_err(|error| format!("cannot start the writer: {error}"))?;

    let engine_running = Arc::new(AtomicBool::new(true));
    let reading = Arc::clone(&engine_running);
    std::thread::Builder::new()
        .name("protocol-reader".into())
        .spawn(move || {
            loop {
                let message = read_message::<WindowMessage, _>(&mut read_half);
                if !reading.load(Ordering::SeqCst) {
                    return;
                }
                match message {
                    Ok(WindowMessage::Request { id, command }) => {
                        on_ui(move || dispatch(|host| host.handle(id, command)));
                    }
                    Ok(WindowMessage::Hello(_)) => {}
                    Err(FrameError::Malformed(_)) => {}
                    Err(_) => {
                        on_ui(|| {
                            dispatch(|host| {
                                host.begin_quit(paneflow_browser_proto::ExitReason::WindowGone)
                            })
                        });
                        return;
                    }
                }
            }
        })
        .map_err(|error| format!("cannot start the reader: {error}"))?;

    Ok(Running {
        out,
        writer,
        stream: accepted.stream,
        engine_running,
    })
}

fn send(stream: &mut Stream, message: HostMessage) -> Result<(), FrameError> {
    match write_message(stream, &message) {
        Err(FrameError::TooLarge { declared, max }) => match message {
            HostMessage::Reply { id, .. } => write_message(
                stream,
                &HostMessage::Reply {
                    id,
                    outcome: Outcome::Failed {
                        error: CommandError::Rejected {
                            reason: format!(
                                "the answer is {declared} bytes, over the {max}-byte protocol limit"
                            ),
                        },
                    },
                },
            ),
            _ => Ok(()),
        },
        other => other,
    }
}

#[cfg(windows)]
fn send_with_fds(
    stream: &mut Stream,
    message: &HostMessage,
    handles: &[SharedHandle],
) -> Result<(), FrameError> {
    let lent = HostMessage::Handles {
        handles: handles.iter().map(|handle| handle.0).collect(),
    };
    write_message(stream, &lent)?;
    write_message(stream, message)
}

#[cfg(target_os = "linux")]
const SEND_FLAGS: libc::c_int = libc::MSG_NOSIGNAL;

#[cfg(all(unix, not(target_os = "linux")))]
const SEND_FLAGS: libc::c_int = 0;

#[cfg(unix)]
fn send_with_fds(
    stream: &mut Stream,
    message: &HostMessage,
    fds: &[SharedHandle],
) -> Result<(), FrameError> {
    use std::os::fd::AsRawFd;
    let framed = paneflow_browser_proto::encode(message)?;
    let raw: Vec<i32> = fds.iter().map(AsRawFd::as_raw_fd).collect();
    let payload = std::mem::size_of_val(raw.as_slice());
    let space = unsafe { libc::CMSG_SPACE(payload as u32) } as usize;
    let mut control = vec![0u8; space];
    let mut iov = libc::iovec {
        iov_base: framed.as_ptr().cast_mut().cast(),
        iov_len: framed.len(),
    };
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_iov = &mut iov;
    header.msg_iovlen = 1;
    header.msg_control = control.as_mut_ptr().cast();
    header.msg_controllen = space as _;
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&header);
        if cmsg.is_null() {
            return Err(FrameError::Io(std::io::Error::other(
                "no room for the frame slot descriptors",
            )));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(payload as u32) as _;
        std::ptr::copy_nonoverlapping(raw.as_ptr().cast::<u8>(), libc::CMSG_DATA(cmsg), payload);
    }
    let sent = loop {
        let sent = unsafe { libc::sendmsg(stream.as_raw_fd(), &header, SEND_FLAGS) };
        if sent >= 0 {
            break sent as usize;
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(FrameError::Io(error));
        }
    };
    if let Some(rest) = framed.get(sent..) {
        stream.write_all(rest)?;
    }
    stream.flush()?;
    Ok(())
}
