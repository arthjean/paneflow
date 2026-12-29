use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::silence::{Dial, NetworkPath, Route, SilenceLimits};
use crate::transport::{Duplex, RemoteStream, TcpLink};

#[derive(Clone)]
pub struct Endpoint(Arc<Target>);

type HangUp = dyn Fn() + Send + Sync;

enum Target {
    Local(PathBuf),
    Remote {
        authority: String,
        destination: String,
        open: Arc<Dial>,
        path: Arc<NetworkPath>,
        answers_data_pings: AtomicBool,
        hang_up: Option<Arc<HangUp>>,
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

    pub fn destination(&self) -> Option<&str> {
        match self.0.as_ref() {
            Target::Local(_) => None,
            Target::Remote { destination, .. } => Some(destination),
        }
    }

    pub fn remote<S: RemoteStream + 'static>(
        authority: &str,
        open: impl Fn(Duration) -> io::Result<S> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::remote_at(authority, authority, open)
    }

    pub fn remote_at<S: RemoteStream + 'static>(
        destination: &str,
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
            destination: destination.to_owned(),
            open: Arc::new(move |timeout| Ok(Box::new(open(timeout)?))),
            path: NetworkPath::to(destination, SilenceLimits::default()),
            answers_data_pings: AtomicBool::new(false),
            hang_up: None,
        })))
    }

    #[must_use]
    pub fn hung_up_by(self, close: impl Fn() + Send + Sync + 'static) -> Self {
        match self.0.as_ref() {
            Target::Local(_) => self,
            Target::Remote {
                authority,
                destination,
                open,
                path,
                answers_data_pings,
                ..
            } => Self(Arc::new(Target::Remote {
                authority: authority.clone(),
                destination: destination.clone(),
                open: Arc::clone(open),
                path: Arc::clone(path),
                answers_data_pings: AtomicBool::new(answers_data_pings.load(Ordering::Acquire)),
                hang_up: Some(Arc::new(close)),
            })),
        }
    }

    pub fn hang_up(&self) {
        if let Target::Remote {
            hang_up: Some(hang_up),
            ..
        } = self.0.as_ref()
        {
            hang_up();
        }
    }

    pub fn with_silence_limits(self, limits: SilenceLimits) -> Self {
        match self.0.as_ref() {
            Target::Local(_) => self,
            Target::Remote {
                authority,
                destination,
                open,
                answers_data_pings,
                hang_up,
                ..
            } => Self(Arc::new(Target::Remote {
                authority: authority.clone(),
                destination: destination.clone(),
                open: Arc::clone(open),
                path: NetworkPath::to(destination, limits),
                answers_data_pings: AtomicBool::new(answers_data_pings.load(Ordering::Acquire)),
                hang_up: hang_up.clone(),
            })),
        }
    }

    pub(crate) fn negotiated_data_pings(&self, revision: u32) {
        if let Target::Remote {
            answers_data_pings, ..
        } = self.0.as_ref()
        {
            answers_data_pings.store(
                revision >= paneflow_api::history::ANSWERED_PINGS_REVISION,
                Ordering::Release,
            );
        }
    }

    pub(crate) fn answers_data_pings(&self) -> bool {
        match self.0.as_ref() {
            Target::Remote {
                answers_data_pings, ..
            } => answers_data_pings.load(Ordering::Acquire),
            Target::Local(_) => false,
        }
    }

    pub(crate) fn route(&self) -> Option<Route> {
        match self.0.as_ref() {
            Target::Local(_) => None,
            Target::Remote { path, open, .. } => Some(Route {
                path: Arc::clone(path),
                dial: Arc::clone(open),
            }),
        }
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
            Target::Remote { open, path, .. } => path.connect(open, timeout),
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
