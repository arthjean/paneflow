use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::transport::{Duplex, RemoteStream, TcpLink};

#[derive(Clone)]
pub struct Endpoint(Arc<Target>);

enum Target {
    Local(PathBuf),
    Remote {
        authority: String,
        open: Box<dyn Fn(Duration) -> io::Result<Duplex> + Send + Sync>,
    },
}

impl Endpoint {
    pub fn websocket(authority: &str, address: std::net::SocketAddr) -> io::Result<Self> {
        Self::remote(authority, move |timeout| {
            let stream = std::net::TcpStream::connect_timeout(&address, timeout)?;
            stream.set_nodelay(true)?;
            TcpLink::new(stream)
        })
    }

    pub fn local_path(&self) -> Option<&Path> {
        match self.0.as_ref() {
            Target::Local(path) => Some(path),
            Target::Remote { .. } => None,
        }
    }

    pub fn remote<S: RemoteStream + 'static>(
        authority: &str,
        open: impl Fn(Duration) -> io::Result<S> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        if authority.is_empty()
            || !authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid HTTP authority",
            ));
        }
        Ok(Self(Arc::new(Target::Remote {
            authority: authority.to_owned(),
            open: Box::new(move |timeout| open(timeout).map(Duplex::remote)),
        })))
    }

    pub(crate) fn authority(&self) -> &str {
        match self.0.as_ref() {
            Target::Local(_) => "paneflow",
            Target::Remote { authority, .. } => authority,
        }
    }

    pub(crate) fn connect(&self, timeout: Duration) -> io::Result<Duplex> {
        match self.0.as_ref() {
            Target::Local(path) => Duplex::connect(path, timeout),
            Target::Remote { open, .. } => open(timeout),
        }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.as_ref() {
            Target::Local(path) => path.display().fmt(f),
            Target::Remote { authority, .. } => f.write_str(authority),
        }
    }
}

impl From<&Path> for Endpoint {
    fn from(path: &Path) -> Self {
        Self(Arc::new(Target::Local(path.to_owned())))
    }
}

impl From<&PathBuf> for Endpoint {
    fn from(path: &PathBuf) -> Self {
        path.as_path().into()
    }
}

impl From<&Endpoint> for Endpoint {
    fn from(endpoint: &Endpoint) -> Self {
        endpoint.clone()
    }
}
