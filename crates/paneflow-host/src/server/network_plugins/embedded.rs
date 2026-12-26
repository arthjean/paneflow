use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use paneflow_api::methods::tailscale::{EnableParams, Https, Status};
use paneflow_wire::client::{Tunnel, Tunnelled, tunnel};
use paneflow_wire::transport::{RemoteStream, TcpLink};
use paneflow_wire::{ApiError, Endpoint, ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::{ACCEPT, ASK, MAX_PENDING, POLL, Plugin, SessionHost, lock, unavailable};

pub(crate) const PATH: &str = "/api/tailnet/dial";
const LISTENER: &str = "https://*:443";

#[derive(Deserialize)]
pub(super) struct Device {
    address: SocketAddr,
    user_id: Option<String>,
    login_name: Option<String>,
    node: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

impl Device {
    pub(super) fn identity(self, id: String) -> paneflow_api::methods::server::CallerIdentity {
        let mut identity = super::super::identity::of_tailnet_device(
            paneflow_wire::tailnet::Device {
                id,
                name: self.node,
                user_id: self.user_id.clone().unwrap_or_default(),
                login_name: self.login_name,
                tags: self.tags,
            },
            self.address,
        );
        identity.user_id = self.user_id;
        identity.path = vec!["tailscale".into()];
        identity
    }
}

#[derive(Default)]
pub(in crate::server) struct Embedded {
    plugin: Mutex<Option<Arc<Plugin>>>,
    startup_error: Mutex<Option<String>>,
}

impl Embedded {
    pub(in crate::server) fn enable(
        &self,
        host: &Arc<SessionHost>,
        options: EnableParams,
    ) -> Result<Status, ApiError> {
        let mut current = lock(&self.plugin);
        if current
            .as_ref()
            .is_some_and(|plugin| plugin.tailnet_status(false).state == "disabled")
            && let Some(previous) = current.take()
        {
            previous.signal_stop();
            previous.join();
        }
        if let Some(plugin) = current.as_ref() {
            let policy = json!({
                "allow_tailnet_members": options.allow_tailnet_members,
                "outbound": options.outbound,
            });
            plugin.control(json!({"type": "policy", "options": policy}))?;
            if let Some(settings) = &plugin.tailscale {
                let mut settings = lock(settings);
                settings.allow_tailnet_members = options.allow_tailnet_members;
                settings.outbound = options.outbound;
            }
            return Ok(plugin.tailnet_status(true));
        }
        *lock(&self.startup_error) = None;
        if let Err(error) = super::trusted::bundled() {
            let text = error.to_string();
            *lock(&self.startup_error) = Some(text.clone());
            return Err(unavailable(text));
        }
        let plugin = Plugin::start(host, "tailscale", Some(LISTENER), Some(options))?;
        *current = Some(Arc::clone(&plugin));
        drop(current);
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let status = plugin.tailnet_status(true);
            if status.state == "disabled"
                && let Some(error) = status.error
            {
                return Err(unavailable(error));
            }
            if status.state != "starting" || Instant::now() >= deadline {
                return Ok(status);
            }
            std::thread::sleep(POLL);
        }
    }

    pub(in crate::server) fn state(&self, local: bool) -> Status {
        lock(&self.plugin).as_ref().map_or_else(
            || Status::disabled(local.then(|| lock(&self.startup_error).clone()).flatten()),
            |plugin| plugin.tailnet_status(local),
        )
    }

    pub(in crate::server) fn stop(&self) {
        let _ = self.disable(false);
    }

    pub(in crate::server) fn disable(&self, logout: bool) -> Result<Status, ApiError> {
        let mut current = lock(&self.plugin);
        if logout && let Some(plugin) = current.as_ref() {
            plugin.control(json!({"type":"logout"}))?;
        }
        if let Some(plugin) = current.take() {
            plugin.signal_stop();
            plugin.join();
        }
        *lock(&self.startup_error) = None;
        Ok(Status::disabled(None))
    }

    pub(in crate::server) fn control(&self, command: Value) -> Result<Status, ApiError> {
        let plugin = self.started()?;
        plugin.control(command)?;
        Ok(plugin.tailnet_status(true))
    }

    fn started(&self) -> Result<Arc<Plugin>, ApiError> {
        lock(&self.plugin)
            .clone()
            .ok_or_else(|| unavailable("Built-in Tailscale is off."))
    }

    pub(in crate::server) fn dial(
        &self,
        host: &str,
        port: u16,
        tls: bool,
    ) -> Result<Box<dyn RemoteStream>, ApiError> {
        let off = || ApiError::new(ErrorCode::Conflict, "Outbound built-in Tailscale is off.");
        let plugin = self.started().map_err(|_| {
            if super::trusted::bundled().is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                ApiError::new(
                    ErrorCode::NotSupported,
                    "This server has no bundled Tailscale provider.",
                )
            } else {
                off()
            }
        })?;
        let status = plugin.tailnet_status(false);
        if status.state == "disabled" || !status.outbound {
            return Err(off());
        }
        if status.state != "running" {
            return Err(unavailable(
                "The built-in Tailscale node is not ready to dial.",
            ));
        }
        let address = match host.parse::<IpAddr>() {
            Ok(IpAddr::V6(_)) => format!("[{host}]:{port}"),
            _ => format!("{host}:{port}"),
        };
        let scheme = if tls { "https" } else { "tailscale" };
        plugin
            .dial(&format!("{scheme}://{address}"))
            .map(|wire| Box::new(wire) as Box<dyn RemoteStream>)
            .map_err(|error| error.with_status(502))
    }
}

impl Plugin {
    pub(super) fn tailnet_status(&self, local: bool) -> Status {
        let report = lock(&self.status);
        let mut status = report.tailscale.clone().unwrap_or_else(|| {
            if report.state == "failed" {
                Status::disabled(report.error.clone())
            } else {
                let mut status = Status::starting();
                status.error = report.error.clone();
                status.https = Some(Https {
                    state: "pending".into(),
                    url: None,
                });
                status
            }
        });
        if !local {
            status.auth_url = None;
            if status.state == "disabled" {
                status.error = status
                    .error
                    .map(|_| "The built-in Tailscale node could not start.".into());
            }
        }
        status
    }

    fn control(&self, mut command: Value) -> Result<(), ApiError> {
        let session = lock(&self.active)
            .clone()
            .ok_or_else(|| unavailable("The Tailscale helper is not ready."))?;
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        command["id"] = json!(id);
        let (reply, responses) = mpsc::sync_channel(1);
        {
            let mut pending = lock(&session.replies);
            if pending.len() >= MAX_PENDING {
                return Err(unavailable(
                    "The Tailscale helper has too many pending commands.",
                ));
            }
            pending.insert(id, reply);
        }
        let result = session
            .send(command)
            .map_err(|error| unavailable(error.to_string()))
            .and_then(|()| {
                responses
                    .recv_timeout(ASK + ACCEPT)
                    .map_err(|_| unavailable("The Tailscale helper did not answer."))
            })
            .and_then(|result| result.map_err(unavailable));
        lock(&session.replies).remove(&id);
        result
    }
}

pub(crate) fn tailnet_address(address: &str) -> Option<(String, u16, bool)> {
    let url = Url::parse(address).ok()?;
    let tls = match url.scheme() {
        "ws" | "tailscale" => false,
        "https" | "wss" => true,
        _ => return None,
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url
        .host_str()?
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if !is_tailnet_host(&host) && !(url.scheme() == "tailscale" && is_host_name(&host)) {
        return None;
    }
    Some((host, url.port().unwrap_or(if tls { 443 } else { 80 }), tls))
}

pub(in crate::server) fn is_host_name(name: &str) -> bool {
    name.parse::<IpAddr>().is_ok()
        || (!name.is_empty()
            && name.len() <= 253
            && name.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }))
}

pub(crate) fn is_tailnet_host(name: &str) -> bool {
    name.parse::<IpAddr>().map_or_else(
        |_| paneflow_api::methods::hosts::tailnet_dns(name),
        |address| match address {
            IpAddr::V4(ip) => ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]),
            IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        },
    )
}

pub(crate) fn endpoint(
    home: &Path,
    address: &str,
    host: &str,
    port: u16,
    tls: bool,
) -> io::Result<Endpoint> {
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let local = paneflow_home::host_endpoint_path(home);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("host", host)
        .append_pair("port", &port.to_string())
        .append_pair("tls", if tls { "1" } else { "0" })
        .finish();
    let path = format!("{PATH}?{query}");
    let system = authority.clone();
    Endpoint::remote_at(address, &authority, move |wait| {
        match tunnel(&local, &path, wait) {
            Ok(Tunnelled::Open(stream)) => Ok(Chosen::Embedded(stream)),
            denied => {
                if !tls && let Ok(stream) = paneflow_wire::tailnet::connect(&system, wait) {
                    return Ok(Chosen::System(stream));
                }
                let message = match denied {
                    Ok(Tunnelled::Refused(response)) => response
                        .json()
                        .and_then(|body| Some(body["error"]["message"].as_str()?.to_owned()))
                        .unwrap_or_else(|| {
                            "The local server refused the Tailscale connection.".into()
                        }),
                    Err(error) => error.to_string(),
                    Ok(Tunnelled::Open(_)) => unreachable!(),
                };
                Err(io::Error::new(io::ErrorKind::NotConnected, message))
            }
        }
    })
}

enum Chosen {
    Embedded(Tunnel),
    System(TcpLink),
}

impl Chosen {
    fn stream(&self) -> &dyn RemoteStream {
        match self {
            Self::Embedded(stream) => stream,
            Self::System(stream) => stream,
        }
    }
}

impl RemoteStream for Chosen {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.stream().recv(buffer, timeout)
    }

    fn send_all(&self, bytes: &[u8], timeout: Duration) -> io::Result<()> {
        self.stream().send_all(bytes, timeout)
    }

    fn send_while(
        &self,
        bytes: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        self.stream().send_while(bytes, timeout, waits_longer)
    }

    fn break_off(&self) {
        self.stream().break_off();
    }
}
