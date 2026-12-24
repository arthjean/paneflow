use std::io;
use std::time::{Duration, Instant};

const WRITE_CHUNK: usize = 64 * 1024;

pub struct CutWrite {
    pub written: usize,
    pub error: io::Error,
}

fn unanswered() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the paneflow endpoint did not answer in time",
    )
}

fn unread() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the paneflow endpoint did not read in time",
    )
}

pub fn read_some(
    mut reader: impl io::Read,
    buffer: &mut [u8],
    timeout: Duration,
    wait: impl Fn(Duration) -> io::Result<()>,
) -> io::Result<usize> {
    if timeout.is_zero() {
        return Err(unanswered());
    }
    let deadline = Instant::now() + timeout;
    loop {
        match reader.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            outcome => return outcome,
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(unanswered());
        }
        wait(remaining)?;
    }
}

pub fn write_all(
    writer: impl io::Write,
    payload: &[u8],
    timeout: Duration,
    wait: impl Fn(Duration) -> io::Result<()>,
) -> Result<(), CutWrite> {
    write_while(writer, payload, timeout, &|| None, wait)
}

pub fn write_while(
    mut writer: impl io::Write,
    payload: &[u8],
    timeout: Duration,
    waits_longer: &dyn Fn() -> Option<Duration>,
    wait: impl Fn(Duration) -> io::Result<()>,
) -> Result<(), CutWrite> {
    let mut deadline = Instant::now() + timeout;
    let mut written = 0;
    let mut late = timeout.is_zero();
    while written < payload.len() {
        if late {
            return Err(CutWrite {
                written,
                error: unread(),
            });
        }
        let end = payload.len().min(written + WRITE_CHUNK);
        let outcome = match writer.write(&payload[written..end]) {
            Ok(0) => Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => {
                written += count;
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait(deadline.saturating_duration_since(Instant::now()))
            }
            Err(error) => Err(error),
        };
        outcome.map_err(|error| CutWrite { written, error })?;
        late = Instant::now() >= deadline;
        if late && written < payload.len() {
            if let Some(longer) = waits_longer() {
                deadline = Instant::now() + longer;
                late = false;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn wait_until_ready(
    socket: std::os::fd::BorrowedFd<'_>,
    events: libc::c_short,
    timeout: Duration,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let whole_millis = timeout.as_nanos().div_ceil(1_000_000);
    let mut readiness = libc::pollfd {
        fd: socket.as_raw_fd(),
        events,
        revents: 0,
    };
    let timeout = libc::c_int::try_from(whole_millis).unwrap_or(libc::c_int::MAX);
    if unsafe { libc::poll(&mut readiness, 1, timeout) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}
