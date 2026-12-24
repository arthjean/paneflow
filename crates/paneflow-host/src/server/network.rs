use std::io;
use std::net::{TcpListener, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const CLOSED_BY_ELEVATION: &str = "a server started with --elevated listens only on its named pipe, where Windows keeps ordinary programs out";

#[derive(Default)]
pub(crate) struct Network {
    closed: AtomicBool,
}

impl Network {
    pub(crate) fn close_for_good(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub(crate) fn allowed(&self) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                CLOSED_BY_ELEVATION,
            ))
        } else {
            Ok(())
        }
    }

    pub(crate) fn listen(&self, address: impl ToSocketAddrs) -> io::Result<TcpListener> {
        self.allowed()?;
        TcpListener::bind(address)
    }
}
