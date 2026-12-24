use crate::access::{AccessList, InvalidAccessList};
use crate::admission::{Admission, Limits};
use crate::certificate::Certificate;
use crate::config::{Config, Places};
use crate::connection::{Door, welcome};
use crate::discovery;
use crate::relay::Relay;
use crate::report::{say, sum_up_the_turned_away};
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const BACKLOG: i32 = 1024;
const BETWEEN_LOOKS: Duration = Duration::from_secs(1);
const LOOKS_PER_SUMMARY: u32 = 60;

const STRANGERS: Limits = Limits {
    at_once: 1024,
    at_once_per_source: 32,
    burst_per_source: 120,
    pace_per_source: Duration::from_millis(250),
    sources: 4096,
};
const DISCOVERIES: Limits = Limits {
    at_once: 2048,
    at_once_per_source: 64,
    burst_per_source: 120,
    pace_per_source: Duration::from_millis(250),
    sources: 4096,
};

#[derive(Debug, thiserror::Error)]
pub enum NotReady {
    #[error("the access list {path} cannot be used: {error}")]
    List {
        path: PathBuf,
        error: InvalidAccessList,
    },
    #[error("the access list {0} is empty: allow a server first")]
    Nobody(PathBuf),
    #[error("the certificate cannot be used: {0}")]
    Certificate(io::Error),
}

pub struct Ready {
    config: Config,
    list: AccessList,
    certificate: Option<Arc<Certificate>>,
}

impl Ready {
    pub fn check(config: Config) -> Result<Self, NotReady> {
        let list = AccessList::read(&config.servers).map_err(|error| NotReady::List {
            path: config.servers.clone(),
            error,
        })?;
        if list.is_empty() {
            return Err(NotReady::Nobody(config.servers));
        }
        let certificate = config
            .tls
            .clone()
            .map(|(chain, key)| Certificate::read(chain, key))
            .transpose()
            .map_err(NotReady::Certificate)?;
        Ok(Self {
            config,
            list,
            certificate,
        })
    }

    pub fn summary(&self) -> String {
        format!(
            "{}: {} servers allowed",
            self.config.address,
            self.list.iter().count()
        )
    }

    pub async fn serve(self) -> io::Result<()> {
        let summary = self.summary();
        let Self {
            config,
            list,
            certificate,
        } = self;
        let listeners = open(&config.listen, Type::STREAM)?
            .into_iter()
            .map(|socket| {
                socket.listen(BACKLOG)?;
                TcpListener::from_std(socket.into())
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut discoveries = Vec::new();
        if let Some(certificate) = &certificate {
            for socket in open(&config.discovery, Type::DGRAM)? {
                discoveries.push(discovery::bind(socket.into(), certificate)?);
            }
        }
        let tls = certificate
            .as_ref()
            .map(|certificate| certificate.tls(b"http/1.1"))
            .transpose()?
            .map(|tls| TlsAcceptor::from(Arc::new(tls)));
        let discovery_port = discoveries
            .first()
            .map(noq::Endpoint::local_addr)
            .transpose()?
            .map(|place| place.port());
        let relay = Arc::new(Relay::new(config.address, config.bytes_per_second, list));
        let door = Arc::new(Door {
            relay: relay.clone(),
            admission: Admission::new(STRANGERS),
            tls,
            discovery_port,
        });
        let mut places = Vec::new();
        for listener in listeners {
            places.push(format!("{}/tcp", listener.local_addr()?));
            tokio::spawn(welcome(listener, door.clone()));
        }
        let discoverers = Admission::new(DISCOVERIES);
        for endpoint in discoveries {
            places.push(format!("{}/udp", endpoint.local_addr()?));
            tokio::spawn(discovery::answer(endpoint, discoverers.clone()));
        }
        say(format_args!("{summary}, serving on {}", places.join(", ")));
        keep_up_to_date(relay, config.servers, certificate).await
    }
}

async fn keep_up_to_date(
    relay: Arc<Relay>,
    servers: PathBuf,
    certificate: Option<Arc<Certificate>>,
) -> io::Result<()> {
    let mut last_complaints = [None, None];
    loop {
        for _ in 0..LOOKS_PER_SUMMARY {
            tokio::time::sleep(BETWEEN_LOOKS).await;
            let (path, held) = (servers.clone(), certificate.clone());
            let (list, renewed) = tokio::task::spawn_blocking(move || {
                let renewed = held.map_or(Ok(false), |held| held.refresh());
                (AccessList::read(&path), renewed)
            })
            .await
            .map_err(io::Error::other)?;
            let list = list.map(|list| relay.allow_only(list));
            if matches!(renewed, Ok(true)) {
                say("the certificate was renewed");
            }
            let complaints = [
                list.err().map(|error| {
                    format!("the access list is unusable, the previous one stays: {error}")
                }),
                renewed.err().map(|error| {
                    format!("the certificate is unusable, the previous one stays: {error}")
                }),
            ];
            for (complaint, last) in complaints.iter().zip(&last_complaints) {
                if let Some(complaint) = complaint.as_ref().filter(|_| complaint != last) {
                    say(complaint);
                }
            }
            last_complaints = complaints;
            relay.close_what_ended(Instant::now());
        }
        sum_up_the_turned_away();
    }
}

fn open(places: &Places, kind: Type) -> io::Result<Vec<Socket>> {
    let port = match places {
        Places::Listed(places) => return places.iter().map(|place| bind(*place, kind)).collect(),
        Places::Every(port) => *port,
    };
    let every = [
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)),
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
    ];
    let mut opened = Vec::new();
    let mut refused = None;
    for place in every {
        match bind(place, kind) {
            Ok(socket) => opened.push(socket),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) =>
            {
                return Err(error);
            }
            Err(error) => refused = Some(error),
        }
    }
    match refused {
        Some(error) if opened.is_empty() => Err(error),
        _ => Ok(opened),
    }
}

fn bind(place: SocketAddr, kind: Type) -> io::Result<Socket> {
    let name_it =
        |error: io::Error| io::Error::new(error.kind(), format!("cannot open {place}: {error}"));
    let protocol = if kind == Type::STREAM {
        Protocol::TCP
    } else {
        Protocol::UDP
    };
    let open = || {
        let socket = Socket::new(Domain::for_address(place), kind, Some(protocol))?;
        if place.is_ipv6() {
            socket.set_only_v6(true)?;
        }
        #[cfg(unix)]
        if kind == Type::STREAM {
            socket.set_reuse_address(true)?;
        }
        socket.set_nonblocking(true)?;
        socket.bind(&place.into())?;
        Ok(socket)
    };
    open().map_err(name_it)
}
