#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

pub mod agent;
pub mod ai_hook;
pub mod call_lane;
pub mod headless;
pub mod hook_log;
pub mod host_control;
pub mod line_wire;
pub mod nonblocking;
pub mod scrollback;
pub mod send_text;

use std::io;
use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::{prelude::*, ConnectOptions, GenericFilePath, Stream};
use interprocess::ConnectWaitMode;
use serde_json::Value;

pub const MAX_FRAME_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcCallError {
    Unreachable(String),
    TimedOut(String),
    Busy(String),
    Failed(String),
}

impl IpcCallError {
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::TimedOut(_) | Self::Busy(_))
    }
}

impl std::fmt::Display for IpcCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(message)
            | Self::TimedOut(message)
            | Self::Busy(message)
            | Self::Failed(message) => f.write_str(message),
        }
    }
}

pub trait IpcTransport {
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;

    fn try_call(&self, method: &str, params: Value) -> Result<Value, IpcCallError> {
        self.call(method, params).map_err(IpcCallError::Failed)
    }
}

pub const HELD_BY_ADMINISTRATOR: &str = "permission denied; the server most likely runs with administrator rights, so only a program that has them can connect. Run this from a terminal opened with Run as administrator";

pub fn reaching_another_program(path: &Path, error: io::Error) -> io::Error {
    if error.to_string() != HELD_BY_ADMINISTRATOR {
        return error;
    }
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "permission denied; the program that listens on {} most likely runs with administrator rights, and this Paneflow server does not. Start that program from an ordinary terminal, or stop the server and run `paneflow host start --elevated` from a terminal opened with Run as administrator",
            path.display()
        ),
    )
}

pub fn connect_with_timeout(socket: &Path, timeout: Duration) -> io::Result<Stream> {
    let options = ConnectOptions::new()
        .name(socket.to_fs_name::<GenericFilePath>()?)
        .wait_mode(ConnectWaitMode::Timeout(timeout));
    #[cfg(windows)]
    {
        windows_pipe::reaching_a_server(|| options.connect_sync())
    }
    #[cfg(not(windows))]
    {
        options.connect_sync()
    }
}

#[cfg(windows)]
pub mod windows_pipe {
    use super::{io, Duration};
    use interprocess::os::windows::named_pipe::{pipe_mode, DuplexPipeStream};
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_NOT_CONNECTED, HANDLE,
        WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    pub fn reaching_a_server<T>(connect: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        paneflow_process::rights::let_ordinary_programs_identify_this_process();
        connect().map_err(|error| {
            if paneflow_process::rights::refused_for_lack_of_rights(&error) {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    super::HELD_BY_ADMINISTRATOR,
                )
            } else {
                error
            }
        })
    }

    struct Event(HANDLE);

    impl Event {
        fn new() -> io::Result<Self> {
            let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if handle.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(handle))
            }
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn pipe_handle(stream: &DuplexPipeStream<pipe_mode::Bytes>) -> HANDLE {
        stream.as_handle().as_raw_handle() as HANDLE
    }

    fn closed_pipe(error: &io::Error) -> bool {
        matches!(
            error.raw_os_error(),
            Some(code)
                if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_PIPE_NOT_CONNECTED as i32
        )
    }

    fn cancel_and_reap(handle: HANDLE, overlapped: &OVERLAPPED) -> bool {
        let _ = unsafe { CancelIoEx(handle, overlapped) };
        let mut transferred = 0;
        unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 1) != 0 }
    }

    fn wait_for_completion(
        handle: HANDLE,
        overlapped: &OVERLAPPED,
        timeout: Duration,
        longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        let wait = |timeout: Duration| {
            let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
            unsafe { WaitForSingleObject(overlapped.hEvent, timeout_ms) }
        };
        let mut waited = wait(timeout);
        while waited == WAIT_TIMEOUT {
            let Some(timeout) = longer() else { break };
            waited = wait(timeout);
        }
        match waited {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT if cancel_and_reap(handle, overlapped) => Ok(()),
            WAIT_TIMEOUT => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "paneflow named-pipe I/O timed out",
            )),
            WAIT_FAILED => {
                let error = io::Error::last_os_error();
                cancel_and_reap(handle, overlapped);
                Err(error)
            }
            other => {
                cancel_and_reap(handle, overlapped);
                Err(io::Error::other(format!(
                    "unexpected WaitForSingleObject result {other}"
                )))
            }
        }
    }

    pub fn write_all(
        stream: &DuplexPipeStream<pipe_mode::Bytes>,
        payload: &[u8],
        timeout: Duration,
    ) -> io::Result<()> {
        write_while(stream, payload, timeout, &|| None)
    }

    pub fn write_while(
        stream: &DuplexPipeStream<pipe_mode::Bytes>,
        mut payload: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        if timeout.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "paneflow named-pipe I/O timed out",
            ));
        }
        let deadline = std::cell::Cell::new(std::time::Instant::now() + timeout);
        let longer =
            || waits_longer().inspect(|longer| deadline.set(std::time::Instant::now() + *longer));
        let handle = pipe_handle(stream);

        while !payload.is_empty() {
            let event = Event::new()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event.0;
            let wanted = payload.len().min(u32::MAX as usize) as u32;
            let started = unsafe {
                WriteFile(
                    handle,
                    payload.as_ptr(),
                    wanted,
                    std::ptr::null_mut(),
                    &mut overlapped,
                )
            };
            if started == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                    return Err(error);
                }
                let remaining = deadline
                    .get()
                    .saturating_duration_since(std::time::Instant::now());
                wait_for_completion(handle, &overlapped, remaining, &longer)?;
            }

            let mut transferred = 0;
            if unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if transferred == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "paneflow IPC write made no progress",
                ));
            }
            payload = &payload[transferred as usize..];
        }
        Ok(())
    }

    pub fn read_some(
        stream: &DuplexPipeStream<pipe_mode::Bytes>,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> io::Result<usize> {
        if timeout.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "paneflow named-pipe I/O timed out",
            ));
        }

        let handle = pipe_handle(stream);
        let event = Event::new()?;
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event.0;
        let wanted = buffer.len().min(u32::MAX as usize) as u32;
        let started = unsafe {
            ReadFile(
                handle,
                buffer.as_mut_ptr(),
                wanted,
                std::ptr::null_mut(),
                &mut overlapped,
            )
        };
        if started == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return if closed_pipe(&error) {
                    Ok(0)
                } else {
                    Err(error)
                };
            }
            wait_for_completion(handle, &overlapped, timeout, &|| None)?;
        }

        let mut transferred = 0;
        if unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, 1) } == 0 {
            let error = io::Error::last_os_error();
            return if closed_pipe(&error) {
                Ok(0)
            } else {
                Err(error)
            };
        }
        Ok(transferred as usize)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn connect_returns_before_its_deadline_when_the_listener_never_accepts() {
        use std::os::unix::net::{UnixListener, UnixStream};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("never-accept.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        let mut held = Vec::new();
        while held.len() < 4096 {
            match UnixStream::connect(&path) {
                Ok(stream) => held.push(stream),
                Err(_) => break,
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let target = path.clone();
        std::thread::spawn(move || {
            let result = connect_with_timeout(&target, Duration::from_millis(150));
            let _ = tx.send(result.is_ok());
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("connect is bounded by its timeout");
    }
}
