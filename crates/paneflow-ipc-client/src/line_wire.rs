use std::io;
use std::path::Path;
use std::time::Duration;

#[cfg(not(windows))]
use interprocess::local_socket::prelude::*;
use interprocess::local_socket::Stream;
#[cfg(windows)]
use interprocess::os::windows::named_pipe::{local_socket, pipe_mode, DuplexPipeStream};

pub const WRITE_DEADLINE: Duration = Duration::from_secs(5);

pub enum LineRead {
    Line(String),
    Eof,
    TooLong,
    Idle,
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

#[cfg(windows)]
enum WindowsWireStream {
    Accepted(local_socket::Stream),
    Connected(DuplexPipeStream<pipe_mode::Bytes>),
}

#[cfg(windows)]
impl WindowsWireStream {
    fn pipe(&self) -> &DuplexPipeStream<pipe_mode::Bytes> {
        match self {
            Self::Accepted(stream) => stream.inner(),
            Self::Connected(stream) => stream,
        }
    }
}

pub struct Wire {
    max_frame: usize,
    max_write: usize,
    #[cfg(windows)]
    stream: WindowsWireStream,
    #[cfg(windows)]
    pending: Vec<u8>,
    #[cfg(not(windows))]
    reader: io::BufReader<Stream>,
    #[cfg(not(windows))]
    writer: Stream,
}

impl Wire {
    pub fn connect(endpoint: &Path, max_frame: usize) -> io::Result<Self> {
        Self::connect_with_timeout(endpoint, max_frame, crate::host_control::REQUEST_DEADLINE)
    }

    pub fn connect_with_timeout(
        endpoint: &Path,
        max_frame: usize,
        timeout: Duration,
    ) -> io::Result<Self> {
        #[cfg(windows)]
        {
            use interprocess::ConnectWaitMode;
            let pipe = DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path_with_wait_mode(
                endpoint.as_os_str(),
                ConnectWaitMode::Timeout(timeout),
            )?;
            Ok(Self {
                max_frame,
                max_write: max_frame,
                stream: WindowsWireStream::Connected(pipe),
                pending: Vec::new(),
            })
        }
        #[cfg(not(windows))]
        {
            Self::new(crate::connect_with_timeout(endpoint, timeout)?, max_frame)
        }
    }

    #[cfg(not(windows))]
    pub fn socket_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        match &self.writer {
            Stream::UdSocket(stream) => stream.as_fd(),
        }
    }

    #[cfg(windows)]
    pub fn pipe_handle(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        use std::os::windows::io::AsHandle;
        self.stream.pipe().as_handle()
    }

    pub fn set_max_frame(&mut self, max_frame: usize) {
        self.max_frame = max_frame;
        self.max_write = self.max_write.max(max_frame);
    }

    pub fn set_max_write(&mut self, max_write: usize) {
        self.max_write = max_write.max(self.max_frame);
    }

    pub fn with_pending(stream: Stream, max_frame: usize, consumed: Vec<u8>) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let mut wire = Self::new(stream, max_frame)?;
            wire.pending = consumed;
            Ok(wire)
        }
        #[cfg(not(windows))]
        {
            if !consumed.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a Unix socket is sniffed by peeking, so nothing can have been consumed",
                ));
            }
            Self::new(stream, max_frame)
        }
    }

    pub fn new(stream: Stream, max_frame: usize) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let Stream::NamedPipe(stream) = stream;
            Ok(Self {
                max_frame,
                max_write: max_frame,
                stream: WindowsWireStream::Accepted(stream),
                pending: Vec::new(),
            })
        }
        #[cfg(not(windows))]
        {
            use interprocess::TryClone;
            let writer = stream.try_clone()?;
            Ok(Self {
                max_frame,
                max_write: max_frame,
                reader: io::BufReader::new(stream),
                writer,
            })
        }
    }

    #[cfg(not(windows))]
    pub fn read_line(&mut self, timeout: Duration) -> io::Result<LineRead> {
        use std::io::{BufRead, Read};
        let _ = self.reader.get_ref().set_recv_timeout(Some(timeout));
        let mut buf = Vec::new();
        loop {
            let remaining = (self.max_frame + 1).saturating_sub(buf.len());
            if remaining == 0 {
                return Ok(LineRead::TooLong);
            }
            let read = match (&mut self.reader)
                .take(remaining as u64)
                .read_until(b'\n', &mut buf)
            {
                Ok(read) => read,
                Err(error) if is_timeout(&error) && buf.is_empty() => {
                    return Ok(LineRead::Idle);
                }
                Err(error) => return Err(error),
            };
            if read == 0 {
                return Ok(if buf.is_empty() {
                    LineRead::Eof
                } else {
                    LineRead::Line(String::from_utf8_lossy(&buf).into_owned())
                });
            }
            if buf.last() == Some(&b'\n') {
                if buf.len() > self.max_frame + 1 {
                    return Ok(LineRead::TooLong);
                }
                return Ok(LineRead::Line(
                    String::from_utf8_lossy(&buf).trim_end().to_string(),
                ));
            }
        }
    }

    #[cfg(windows)]
    pub fn read_line(&mut self, timeout: Duration) -> io::Result<LineRead> {
        use crate::windows_pipe::read_some;
        let deadline = std::time::Instant::now() + timeout;
        let mut scratch = [0u8; 4096];
        loop {
            if let Some(newline) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=newline).collect();
                if line.len() > self.max_frame + 1 {
                    return Ok(LineRead::TooLong);
                }
                return Ok(LineRead::Line(
                    String::from_utf8_lossy(&line).trim_end().to_string(),
                ));
            }
            if self.pending.len() > self.max_frame {
                return Ok(LineRead::TooLong);
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let read = match read_some(self.stream.pipe(), &mut scratch, remaining) {
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if is_timeout(&error) && self.pending.is_empty() => {
                    return Ok(LineRead::Idle);
                }
                Err(error) => return Err(error),
            };
            if read == 0 {
                return Ok(if self.pending.is_empty() {
                    LineRead::Eof
                } else {
                    let line = std::mem::take(&mut self.pending);
                    LineRead::Line(String::from_utf8_lossy(&line).into_owned())
                });
            }
            self.pending.extend_from_slice(&scratch[..read]);
        }
    }

    #[cfg(not(windows))]
    pub fn read_exact_with_timeout(
        &mut self,
        len: usize,
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let _ = self.reader.get_ref().set_recv_timeout(Some(timeout));
        let mut buf = vec![0u8; len];
        self.reader.read_exact(&mut buf)?;
        Ok(buf)
    }

    #[cfg(windows)]
    pub fn read_exact_with_timeout(
        &mut self,
        len: usize,
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        use crate::windows_pipe::read_some;
        let deadline = std::time::Instant::now() + timeout;
        let mut scratch = [0u8; 4096];
        while self.pending.len() < len {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let read = match read_some(self.stream.pipe(), &mut scratch, remaining) {
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if read == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            self.pending.extend_from_slice(&scratch[..read]);
        }
        Ok(self.pending.drain(..len).collect())
    }

    pub fn write_line_with_timeout(&mut self, line: &[u8], timeout: Duration) -> io::Result<()> {
        if line.len() > self.max_write {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("control frame exceeds the {} byte limit", self.max_write),
            ));
        }
        let mut payload = Vec::with_capacity(line.len() + 1);
        payload.extend_from_slice(line);
        payload.push(b'\n');
        self.write_raw_with_timeout(&payload, timeout)
    }

    pub fn write_raw_with_timeout(&mut self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        #[cfg(windows)]
        {
            crate::windows_pipe::write_all(self.stream.pipe(), payload, timeout)
        }
        #[cfg(not(windows))]
        {
            use std::io::Write;
            let _ = self.writer.set_send_timeout(Some(timeout));
            self.writer.write_all(payload)?;
            self.writer.flush()
        }
    }

    pub fn write_json(&mut self, value: &serde_json::Value) -> io::Result<()> {
        self.write_json_with_timeout(value, WRITE_DEADLINE)
    }

    pub fn write_json_with_timeout(
        &mut self,
        value: &serde_json::Value,
        timeout: Duration,
    ) -> io::Result<()> {
        let line = serde_json::to_vec(value).map_err(io::Error::other)?;
        self.write_line_with_timeout(&line, timeout)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions};

    #[test]
    fn a_busy_windows_pipe_obeys_the_requested_connect_timeout() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-wire-timeout-{}-{}",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ));
        let listener = ListenerOptions::new()
            .name(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap())
            .create_sync()
            .unwrap();
        let held =
            Stream::connect(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap()).unwrap();
        let accepted = listener.accept().unwrap();
        drop(listener);
        let started = std::time::Instant::now();
        let error = match Wire::connect_with_timeout(&endpoint, 1024, Duration::from_millis(100)) {
            Ok(_) => panic!("no acceptor remains"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        let control = crate::host_control::HostControl::open(
            &endpoint,
            "bounded-control",
            Duration::from_millis(100),
        );
        assert!(
            matches!(control, Err(crate::host_control::ControlConnectError::Transport(error)) if error.kind() == io::ErrorKind::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(accepted);
        drop(held);
    }

    #[test]
    fn a_read_that_times_out_as_a_line_arrives_keeps_the_line() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-wire-race-{}-{}",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ));
        let listener = ListenerOptions::new()
            .name(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap())
            .create_sync()
            .unwrap();
        let lines = 1_000usize;
        let writer = std::thread::spawn(move || {
            let mut wire = Wire::new(listener.accept().unwrap(), 1024).unwrap();
            for index in 0..lines {
                let pause = std::time::Duration::from_micros(((index * 7919) % 1500) as u64);
                let started = std::time::Instant::now();
                while started.elapsed() < pause {
                    std::hint::spin_loop();
                }
                wire.write_line_with_timeout(index.to_string().as_bytes(), Duration::from_secs(5))
                    .unwrap();
            }
        });
        let mut reader =
            Wire::connect_with_timeout(&endpoint, 1024, Duration::from_secs(5)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut next = 0usize;
        while next < lines {
            assert!(
                std::time::Instant::now() < deadline,
                "only {next} lines arrived"
            );
            match reader.read_line(Duration::from_millis(1)) {
                Ok(LineRead::Line(line)) => {
                    assert_eq!(line, next.to_string(), "line {next} was lost or torn");
                    next += 1;
                }
                Ok(LineRead::Idle) => {}
                Ok(other) => panic!("unexpected read {:?}", std::mem::discriminant(&other)),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {}
                Err(error) => panic!("read failed: {error}"),
            }
        }
        writer.join().unwrap();
    }
}
