use crate::budget::{Budget, TotalBudget};
use crate::frames::{Frames, Passage};
use crate::line::{Line, Metered, Quota};
use crate::locked;
use crate::report::{nickname, say, turned_away};
use hyper::http::{HeaderValue, request::Parts};
use iroh_base::EndpointId;
use iroh_relay::KeyCache;
use iroh_relay::http::{CLIENT_AUTH_HEADER, ProtocolVersion};
use iroh_relay::protos::handshake::serverside_url_bound;
use iroh_relay::server::client::Config;
use iroh_relay::server::clients::Clients;
use iroh_relay::server::streams::{MaybeTlsStream, RelayedStream};
use iroh_relay::server::{
    Access, AccessControl, ClientRequest, ConnectionId, DynAccessControl, Metrics, RelayUrls,
};
use paneflow_relay_protocol::{
    Identity, PairingSecret, REFUSED_DEVICE, REFUSED_PAIRING_GUEST, REFUSED_PAIRING_SECRET,
};
use socket2::SockRef;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAIRING_BYTES_PER_SECOND: u32 = 64 * 1024;
const WAITING_MESSAGES: usize = 512;
const DEVICE_SOCKET_BYTES: usize = 256 * 1024;
#[cfg(target_os = "linux")]
const UNSENT_SOCKET_BYTES: u32 = 64 * 1024;
const LONGEST_WRITE: Duration = Duration::from_secs(30);
const REMEMBERED_KEYS: usize = 1024;

pub(crate) type Wire = Metered<MaybeTlsStream>;

#[derive(Debug)]
enum Entrance {
    Devices,
    Pairing([u8; 32]),
}

#[derive(Debug, Default)]
struct Seats {
    is_closed: bool,
    devices: HashMap<Identity, Arc<Quota>>,
    lines: HashMap<Identity, (ConnectionId, Arc<Line>)>,
}

#[derive(Debug)]
pub(crate) struct Space {
    label: String,
    server: Identity,
    entrance: Entrance,
    bytes_per_second: u32,
    urls: RelayUrls,
    clients: Clients,
    metrics: Arc<Metrics>,
    keys: KeyCache,
    budget: Arc<Budget>,
    seats: Mutex<Seats>,
}

impl Space {
    pub(crate) fn of_devices(
        name: &str,
        server: Identity,
        url: &str,
        bytes_per_second: u32,
        total: TotalBudget,
    ) -> Option<Arc<Self>> {
        Self::new(
            name.into(),
            server,
            Entrance::Devices,
            url,
            bytes_per_second,
            total,
        )
    }

    pub(crate) fn of_pairing(
        name: &str,
        server: Identity,
        access: [u8; 32],
        url: &str,
        bytes_per_second: u32,
        total: TotalBudget,
    ) -> Option<Arc<Self>> {
        Self::new(
            format!("{name} (pairing)"),
            server,
            Entrance::Pairing(access),
            url,
            bytes_per_second.min(PAIRING_BYTES_PER_SECOND),
            total,
        )
    }

    fn new(
        label: String,
        server: Identity,
        entrance: Entrance,
        url: &str,
        bytes_per_second: u32,
        total: TotalBudget,
    ) -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            label,
            server,
            entrance,
            bytes_per_second,
            urls: RelayUrls::new([url.parse().ok()?]).ok()?,
            clients: Clients::default(),
            metrics: Arc::default(),
            keys: KeyCache::new(REMEMBERED_KEYS),
            budget: Budget::new(total),
            seats: Mutex::default(),
        }))
    }

    pub(crate) fn declare(&self, devices: &BTreeSet<Identity>) {
        let mut seats = locked(&self.seats);
        let before = seats.devices.len();
        let mut changed = false;
        seats.devices.retain(|device, _| {
            let stays = devices.contains(device);
            changed |= !stays;
            stays
        });
        for device in devices {
            seats.devices.entry(*device).or_insert_with(|| {
                changed = true;
                Quota::new(self.bytes_per_second)
            });
        }
        seats.lines.retain(|device, (_, line)| {
            let stays = *device == self.server || devices.contains(device);
            if !stays {
                line.cut();
                self.budget.close(device);
                say(format_args!(
                    "{}: device {} removed",
                    self.label,
                    nickname(device)
                ));
            }
            stays
        });
        if changed {
            say(format_args!(
                "{}: {before} devices before, {} now",
                self.label,
                seats.devices.len()
            ));
        }
    }

    pub(crate) fn has_its_server(&self) -> bool {
        locked(&self.seats).lines.contains_key(&self.server)
    }

    pub(crate) fn close(&self) {
        let mut seats = locked(&self.seats);
        if !std::mem::replace(&mut seats.is_closed, true) {
            say(format_args!("{}: closed", self.label));
        }
        for (_, (_, line)) in seats.lines.drain() {
            line.cut();
        }
    }

    fn admits(&self, key: &Identity, token: Option<&str>) -> Result<(), &'static str> {
        let mut seats = locked(&self.seats);
        let is_server = *key == self.server;
        if seats.is_closed {
            return Err(match self.entrance {
                Entrance::Devices => REFUSED_DEVICE,
                Entrance::Pairing(_) => REFUSED_PAIRING_SECRET,
            });
        }
        match &self.entrance {
            Entrance::Devices if is_server || seats.devices.contains_key(key) => Ok(()),
            Entrance::Devices => Err(REFUSED_DEVICE),
            Entrance::Pairing(access) => {
                let opens = token
                    .and_then(PairingSecret::from_token)
                    .is_some_and(|secret| secret.opens(access));
                if !opens {
                    return Err(REFUSED_PAIRING_SECRET);
                }
                if is_server || seats.devices.contains_key(key) {
                    return Ok(());
                }
                if seats.lines.keys().any(|seated| *seated != self.server) {
                    return Err(REFUSED_PAIRING_GUEST);
                }
                let quota = seats.devices.drain().next().map(|(_, quota)| quota);
                let quota = quota.unwrap_or_else(|| Quota::new(self.bytes_per_second));
                seats.devices.insert(*key, quota);
                Ok(())
            }
        }
    }

    pub(crate) async fn enter(self: Arc<Self>, wire: Wire, parts: Parts, line: Arc<Line>) -> bool {
        let proof: Option<HeaderValue> = parts.headers.get(CLIENT_AUTH_HEADER).cloned();
        let mut frames = Frames::new(wire);
        let Ok(proven) = serverside_url_bound(&mut frames, proof, &self.urls).await else {
            turned_away();
            return false;
        };
        let key = Identity::new(*proven.client_key.as_bytes());
        let request = ClientRequest::new(proven.client_key, ProtocolVersion::V3, parts);
        let access: Arc<dyn DynAccessControl> = self.clone();
        let Ok(guard) = proven.authorize_with(&request, &access, &mut frames).await else {
            turned_away();
            return false;
        };
        let is_server = key == self.server;
        let mut seats = locked(&self.seats);
        let quota = seats.devices.get(&key).cloned();
        if seats.is_closed || (!is_server && quota.is_none()) {
            drop(seats);
            return false;
        }
        if is_server {
            line.grant(None);
        } else {
            line.grant(quota);
            bound_socket(frames.get_ref().get_ref());
        }
        self.budget.open(key, is_server);
        frames.seat(Passage {
            only_reaches: (!is_server).then_some(self.server),
            budget: self.budget.clone(),
        });
        let mut client = Config::new(
            guard,
            RelayedStream::new(frames, self.keys.clone()),
            ProtocolVersion::V3,
        );
        client.write_timeout = LONGEST_WRITE;
        client.channel_capacity = WAITING_MESSAGES;
        self.clients.register(client, self.metrics.clone());
        let earlier = seats.lines.insert(key, (request.connection_id(), line));
        if let Some((_, earlier)) = earlier {
            earlier.cut();
        }
        drop(seats);
        say(format_args!("{}: {} connected", self.label, self.who(&key)));
        true
    }

    #[cfg(test)]
    pub(crate) fn pretend_connected(&self, key: Identity) {
        let connection = ClientRequest::new(
            iroh_base::SecretKey::from_bytes(&[1; 32]).public(),
            ProtocolVersion::V3,
            hyper::Request::new(()).into_parts().0,
        );
        let line = (connection.connection_id(), Arc::default());
        locked(&self.seats).lines.insert(key, line);
    }

    fn who(&self, key: &Identity) -> String {
        if *key == self.server {
            "server".into()
        } else {
            format!("device {}", nickname(key))
        }
    }
}

fn bound_socket(stream: &MaybeTlsStream) {
    let stream = match stream {
        MaybeTlsStream::Plain(stream) => stream,
        MaybeTlsStream::Tls(stream) => stream.get_ref().0,
        _ => return,
    };
    let socket = SockRef::from(stream);
    #[cfg(target_os = "linux")]
    let _ = socket.set_tcp_notsent_lowat(UNSENT_SOCKET_BYTES);
    let _ = socket.set_send_buffer_size(DEVICE_SOCKET_BYTES);
    let _ = socket.set_recv_buffer_size(DEVICE_SOCKET_BYTES);
}

impl AccessControl for Space {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let key = Identity::new(*request.endpoint_id().as_bytes());
        match self.admits(&key, request.auth_token().as_deref()) {
            Ok(()) => Access::Allow,
            Err(reason) => Access::Deny {
                reason: Some(reason.into()),
            },
        }
    }

    fn on_disconnect(&self, endpoint: EndpointId, connection: ConnectionId) {
        let key = Identity::new(*endpoint.as_bytes());
        let mut seats = locked(&self.seats);
        if seats
            .lines
            .get(&key)
            .is_some_and(|(seated, _)| *seated == connection)
        {
            seats.lines.remove(&key);
            self.budget.close(&key);
            drop(seats);
            say(format_args!("{}: {} left", self.label, self.who(&key)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_device_keeps_an_allowance_of_its_own_across_declarations() {
        let server = Identity::new([1; 32]);
        let (phone, laptop) = (Identity::new([2; 32]), Identity::new([3; 32]));
        let url = "https://relay.example.com/s/";
        let space = Space::of_devices("home", server, url, 65536, TotalBudget::new()).unwrap();
        let quota = |device| locked(&space.seats).devices[device].clone();
        space.declare(&[phone, laptop].into());
        let first = quota(&phone);
        assert!(!Arc::ptr_eq(&first, &quota(&laptop)));
        space.declare(&[phone].into());
        assert!(Arc::ptr_eq(&first, &quota(&phone)));
    }

    #[test]
    fn a_connected_server_is_known_to_be_there() {
        let server = Identity::new([1; 32]);
        let url = "https://relay.example.com/s/";
        let space = Space::of_devices("home", server, url, 65536, TotalBudget::new()).unwrap();
        assert!(!space.has_its_server());
        space.pretend_connected(server);
        assert!(space.has_its_server());
        space.close();
        assert!(!space.has_its_server());
    }
}
