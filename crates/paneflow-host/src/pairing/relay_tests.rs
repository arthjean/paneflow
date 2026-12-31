#![allow(clippy::unwrap_used)]
use super::client::{Credentials, Route};
use super::clock::Clock;
use super::*;
use crate::server::tests::test_endpoint;
use iroh::tls::CaTlsConfig;
use paneflow_relay::{AccessList, Config, Ready};
use paneflow_wire::transport::RemoteStream;
use paneflow_wire::{Duplex, FrontDoor};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use tempfile::TempDir;

const PATIENCE: Duration = Duration::from_secs(60);

fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !holds() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn free_port() -> u16 {
    static CLAIMS: Mutex<Vec<TcpListener>> = Mutex::new(Vec::new());
    let first = std::process::id() % 11_000;
    let port = (0..11_000)
        .map(|step| 10_000 + ((first + step) % 11_000) as u16 * 2)
        .find_map(|claimed| {
            let claim = TcpListener::bind(("127.0.0.1", claimed)).ok()?;
            let is_free = ["127.0.0.1", "::1"].iter().all(|host| {
                TcpListener::bind((*host, claimed + 1)).is_ok()
                    && UdpSocket::bind((*host, claimed + 1)).is_ok()
            });
            is_free.then(|| {
                CLAIMS.lock().unwrap().push(claim);
                claimed + 1
            })
        });
    port.unwrap()
}

struct LocalRelay {
    address: String,
    folder: TempDir,
    trust: CaTlsConfig,
    serving: Option<tokio::runtime::Runtime>,
}

impl LocalRelay {
    fn new(is_encrypted: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let port = free_port();
        let mut trust = CaTlsConfig::default();
        let mut text = format!("listen = ['127.0.0.1:{port}']\n");
        let scheme = if is_encrypted {
            let key = rcgen::KeyPair::generate().unwrap();
            let certificate = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
                .unwrap()
                .self_signed(&key)
                .unwrap();
            trust = CaTlsConfig::custom_roots([certificate.der().clone()]);
            std::fs::write(folder.path().join("chain.crt"), certificate.pem()).unwrap();
            std::fs::write(folder.path().join("tls.key"), key.serialize_pem()).unwrap();
            text.push_str(&format!(
                "certificate = 'chain.crt'\nprivate_key = 'tls.key'\ndiscovery = ['127.0.0.1:{}']\n",
                free_port()
            ));
            "https"
        } else {
            "http"
        };
        let address = format!("{scheme}://127.0.0.1:{port}/");
        std::fs::write(
            folder.path().join("relay.toml"),
            format!("address = '{address}'\nservers = 'servers'\n{text}"),
        )
        .unwrap();
        Self {
            address,
            folder,
            trust,
            serving: None,
        }
    }

    fn serve_for(&mut self, server: &Site) {
        let config = Config::read(&self.folder.path().join("relay.toml")).unwrap();
        let mut list = AccessList::default();
        list.allow(server.identity(), "studio").unwrap();
        list.write(config.servers()).unwrap();
        self.start();
    }

    fn start(&mut self) {
        let config = Config::read(&self.folder.path().join("relay.toml")).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.spawn(Ready::check(config).unwrap().serve());
        self.serving = Some(runtime);
        let port = self.address.trim_end_matches('/').rsplit_once(':').unwrap();
        eventually("the relay listens", || {
            std::net::TcpStream::connect(format!("127.0.0.1:{}", port.1)).is_ok()
        });
    }

    fn stop(&mut self) {
        self.serving.take().unwrap().shutdown_background();
    }
}

struct Site {
    service: Service,
    home: TempDir,
    host: Arc<crate::SessionHost>,
}

impl Site {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let host = crate::SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        Self {
            service: Service::default(),
            home,
            host,
        }
    }

    fn identity(&self) -> paneflow_relay_protocol::Identity {
        let (_, key) = Registry::open(self.home.path(), None).unwrap();
        paneflow_relay_protocol::Identity::new(key.public_key_raw().try_into().unwrap())
    }

    fn configure(&self, pairing: serde_json::Value) {
        std::fs::write(
            paneflow_home::config_path_in(self.home.path()),
            serde_json::json!({"server": {"pairing": pairing}}).to_string(),
        )
        .unwrap();
    }

    fn start(&self, paths: Paths) -> Result<(), ApiError> {
        let target = (Arc::downgrade(&self.host), Arc::new(AtomicBool::new(false)));
        self.service
            .configure_through(self.home.path(), Some(target), paths)
    }

    fn open(&self) -> String {
        self.service.invite(Some("Studio"), PATIENCE).unwrap()
    }

    fn status(&self) -> PairingStatus {
        self.service.status(self.home.path())
    }

    fn pair(&self, laptop: &TempDir, paths: &Paths) -> (Entry, String) {
        let pending = Device::generate()
            .unwrap()
            .begin_through(&self.open(), "Laptop", paths)
            .unwrap();
        let id = pending.request.device_id.clone();
        self.service.decide(&id, true).unwrap();
        (pending.wait(laptop.path()).unwrap(), id)
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.service.stop();
        let _ = self.host.request_shutdown(true);
    }
}

fn relayed() -> (LocalRelay, Site) {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    site.configure(serde_json::json!({"relay": relay.address}));
    site.start(Paths::default()).unwrap();
    (relay, site)
}

fn ask(stream: &dyn RemoteStream) -> String {
    answer_to(
        stream,
        b"GET /api/help HTTP/1.1\r\nHost: pair.invalid\r\n\r\n",
    )
}

fn answer_to(stream: &dyn RemoteStream, request: &[u8]) -> String {
    stream.send_all(request, PATIENCE).unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        match stream.recv(&mut chunk, PATIENCE).unwrap() {
            0 => break,
            count => answer.extend_from_slice(&chunk[..count]),
        }
    }
    String::from_utf8(answer).unwrap()
}

fn is_cut(stream: &dyn RemoteStream) -> bool {
    !matches!(stream.recv(&mut [0; 16], PATIENCE), Err(error) if error.kind() == io::ErrorKind::TimedOut)
}

fn field<'a>(link: &'a str, name: &str) -> &'a str {
    let (_, rest) = link.split_once(&format!("&{name}=")).unwrap();
    rest.split('&').next().unwrap()
}

#[test]
fn a_server_nobody_can_reach_pairs_a_device_through_the_relay_and_serves_it() {
    let (_relay, site) = relayed();
    let before = site.status();
    assert_eq!(before.state, PairingState::Off);
    assert_eq!(before.relay.unwrap().state, RelayState::Idle);
    let laptop = tempfile::tempdir().unwrap();
    let link = site.open();
    assert!(link.starts_with("paneflow://pair?a=&k="), "{link}");
    let server = BASE64.encode(site.identity().as_bytes());
    assert_eq!(field(&link, "e"), server);
    assert_ne!(field(&link, "s"), field(&link, "t"));

    let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
    let waiting = site.status();
    assert_eq!(waiting.state, PairingState::On);
    assert!(waiting.open_until.is_some());
    let request = waiting.request.clone().unwrap();
    assert_eq!(request.code, pending.request.code);
    assert_eq!(request.name, "Laptop");
    let shown = serde_json::to_string(&waiting).unwrap();
    for secret in [field(&link, "s"), field(&link, "t"), &server] {
        assert!(!shown.contains(secret), "{shown}");
    }

    site.service.decide(&request.device_id, true).unwrap();
    let entry = pending.wait(laptop.path()).unwrap();
    let relay = entry.relay_address().unwrap();
    assert_eq!(entry.addresses(), [relay]);

    let tunnels = Tunnels::default();
    let first = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .unwrap();
    let second = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .unwrap();
    assert!(ask(&*second).starts_with("HTTP/1.1 200"));
    assert_eq!(tunnels.open_tunnels(), 1);
    assert!(ask(&*first).starts_with("HTTP/1.1 200"));
    let status = site.status();
    assert_eq!(status.open_until, None);
    assert_eq!(status.request, None);
    assert_eq!(status.devices.len(), 1);
    assert_eq!(status.devices[0].name, "Laptop");
    assert!(status.devices[0].paired_at.is_some());
}

#[test]
fn an_expired_used_or_closed_link_opens_nothing_through_the_relay() {
    let (_relay, site) = relayed();
    let refused = |link: &str| {
        let attempt = Device::generate().unwrap().begin(link, "Other");
        attempt.err().unwrap().kind()
    };

    let link = site.open();
    let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
    assert_eq!(refused(&link), io::ErrorKind::AlreadyExists);
    let id = pending.request.device_id.clone();
    site.service.decide(&id, true).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    pending.wait(laptop.path()).unwrap();
    let kind = refused(&link);
    assert!(
        matches!(
            kind,
            io::ErrorKind::PermissionDenied | io::ErrorKind::NotConnected
        ),
        "{kind:?}"
    );
    site.service.remove(site.home.path(), &id).unwrap();

    let link = site.open();
    let listener = site.service.listener();
    let front = Arc::clone(&listener.as_ref().unwrap().front);
    drop(listener);
    front.window().as_mut().unwrap().expires = Clock::default().after(Duration::ZERO);
    assert_eq!(refused(&link), io::ErrorKind::PermissionDenied);

    let link = site.open();
    site.service.close();
    assert_eq!(site.status().open_until, None);
    let kind = refused(&link);
    assert!(
        matches!(
            kind,
            io::ErrorKind::PermissionDenied | io::ErrorKind::NotConnected
        ),
        "{kind:?}"
    );

    let first = site.open();
    let second = site.open();
    let _ = refused(&first);
    Device::generate()
        .unwrap()
        .begin(&second, "Laptop")
        .unwrap();
    assert_eq!(site.status().devices, []);
}

fn on_both_routes(paths: Paths) -> (LocalRelay, Site) {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"], "relay": relay.address}));
    site.start(paths).unwrap();
    (relay, site)
}

fn by_each_route(link: &str) -> [String; 2] {
    let (head, rest) = link.split_once("?a=").unwrap();
    let (addresses, rest) = rest.split_once('&').unwrap();
    assert!(!addresses.is_empty());
    let (direct, _) = link.split_once("&e=").unwrap();
    [direct.to_owned(), format!("{head}?a=&{rest}")]
}

#[test]
fn a_rejected_device_is_barred_and_leaves_its_link_to_another() {
    let (_relay, site) = on_both_routes(Paths::default());
    for route in 0..2 {
        let link = &by_each_route(&site.open())[route];
        let open_until = site.status().open_until;
        let turned_away = Device::generate().unwrap();
        let pending = turned_away.begin(link, "Laptop").unwrap();
        let laptop = tempfile::tempdir().unwrap();
        site.service
            .decide(&pending.request.device_id, false)
            .unwrap();
        let told = pending.wait(laptop.path()).err().unwrap();
        assert_eq!(
            told.to_string(),
            "The other computer declined this request."
        );
        assert!(!paneflow_home::pairing_dir_in(laptop.path()).exists());

        let status = site.status();
        assert_eq!(status.open_until, open_until, "route {route}");
        assert_eq!(status.request, None);
        assert_eq!(
            turned_away.begin(link, "Laptop").err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );

        let pending = Device::generate().unwrap().begin(link, "Tablet").unwrap();
        let request = site.status().request.unwrap();
        assert_eq!(request.code, pending.request.code);
        site.service.decide(&request.device_id, true).unwrap();
        pending.wait(laptop.path()).unwrap();
        assert_eq!(site.status().open_until, None);
        assert!(Device::generate().unwrap().begin(link, "Late").is_err());
    }
}

#[test]
fn a_device_that_stops_asking_is_forgotten_and_leaves_its_link_to_another() {
    let seconds = Arc::new(AtomicU64::new(1_000));
    let reading = Arc::clone(&seconds);
    let (_relay, site) = on_both_routes(Paths {
        clock: Clock::reading(move || Duration::from_secs(reading.load(Ordering::Acquire))),
        ..Paths::default()
    });
    for route in 0..2 {
        let link = &by_each_route(&site.open())[route];
        let open_until = site.status().open_until;
        drop(Device::generate().unwrap().begin(link, "Laptop").unwrap());
        assert_eq!(site.status().request.unwrap().name, "Laptop");
        let early = Device::generate().unwrap().begin(link, "Tablet");
        assert_eq!(early.err().unwrap().kind(), io::ErrorKind::AlreadyExists);

        eventually("the device is forgotten", || {
            seconds.fetch_add(1, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(500));
            site.status().request.is_none()
        });
        assert_eq!(site.status().open_until, open_until, "route {route}");
        let pending = Device::generate().unwrap().begin(link, "Tablet").unwrap();
        let request = site.status().request.unwrap();
        assert_eq!(request.code, pending.request.code);
        site.service.decide(&request.device_id, true).unwrap();
        let laptop = tempfile::tempdir().unwrap();
        pending.wait(laptop.path()).unwrap();
    }
}

#[test]
fn a_device_that_keeps_asking_is_not_forgotten() {
    let seconds = Arc::new(AtomicU64::new(1_000));
    let reading = Arc::clone(&seconds);
    let (_relay, site) = on_both_routes(Paths {
        clock: Clock::reading(move || Duration::from_secs(reading.load(Ordering::Acquire))),
        ..Paths::default()
    });
    for link in by_each_route(&site.open()) {
        let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
        for _ in 0..5 {
            seconds.fetch_add(20, Ordering::AcqRel);
            std::thread::sleep(LOOK_AT_THE_CLOCK);
        }
        assert_eq!(site.status().request.unwrap().name, "Laptop");
        site.service
            .decide(&pending.request.device_id, false)
            .unwrap();
    }
}

#[test]
fn one_link_lets_one_device_ask_whichever_route_it_takes() {
    let (_relay, site) = on_both_routes(Paths::default());
    for direct_first in [true, false] {
        let [direct, relayed] = by_each_route(&site.open());
        let (first, second) = if direct_first {
            (direct, relayed)
        } else {
            (relayed, direct)
        };
        let asked = Device::generate().unwrap().begin(&first, "First").unwrap();
        let refusal = Device::generate().unwrap().begin(&second, "Second");
        assert_eq!(
            refusal.err().unwrap().kind(),
            io::ErrorKind::AlreadyExists,
            "direct first: {direct_first}"
        );
        assert_eq!(site.status().request.unwrap().name, "First");
        site.service
            .decide(&asked.request.device_id, false)
            .unwrap();
    }
}

#[test]
fn removing_a_device_cuts_what_it_holds_on_every_route_and_the_client_stops() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"], "relay": relay.address}));
    site.start(Paths::default()).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, id) = site.pair(&laptop, &Paths::default());
    let tunnels = Tunnels::default();
    let dial = || tunnels.dial(laptop.path(), &entry.fingerprint(), ());
    let direct = || {
        transport::api(
            &entry.credentials.addresses,
            entry.credentials.pin,
            &entry.credentials.device().unwrap(),
            PATIENCE,
        )
        .unwrap()
        .0
    };
    let over_tls = direct();
    over_tls
        .send_all(b"GET /api/help HTTP/1.1\r\n", PATIENCE)
        .unwrap();
    eventually("the device is connected", || {
        site.status().devices[0].connected
    });
    let (idle, asking) = (dial().unwrap(), dial().unwrap());
    asking
        .send_all(b"GET /api/help HTTP/1.1\r\n", PATIENCE)
        .unwrap();
    let connection = tunnels.connection(&entry.fingerprint());
    let served = {
        let slot = site.service.listener();
        let tunnels = slot.as_ref().unwrap().front.tunnels();
        tunnels.values().cloned().collect::<Vec<_>>()
    };
    assert_eq!(served.len(), 1);

    site.service.remove(site.home.path(), &id).unwrap();
    assert!(served[0].close_reason().is_some());
    for stream in [&*idle, &*asking, &over_tls as &dyn RemoteStream] {
        assert!(is_cut(stream));
    }
    let reason = quic::within(PATIENCE, async { Ok(connection.closed().await) }).unwrap();
    assert_ne!(reason, iroh::endpoint::ConnectionError::TimedOut);
    assert_eq!(site.status().devices, []);

    eventually("the relay refuses the device", || {
        dial().is_err_and(|refusal| {
            refusal.status == 403 && refusal.data.unwrap()["reason"] == "device_not_paired"
        })
    });
    let over_tls = Duplex::remote(direct());
    drop(over_tls);
    assert!(ask(&direct()).starts_with("HTTP/1.1 403"));
    tunnels.sweep();
    drop((idle, asking));
    tunnels.sweep();
    assert_eq!(tunnels.open_tunnels(), 0);
}

#[test]
fn a_device_confirmed_as_its_link_expires_learns_that_it_is_paired() {
    let site = Site::new();
    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"]}));
    site.start(Paths::default()).unwrap();
    let link = site.open();
    let front = Arc::clone(&site.service.listener().as_ref().unwrap().front);
    let expires = Clock::default().after(Duration::from_secs(3));
    front.window().as_mut().unwrap().expires = expires.clone();
    let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
    let id = pending.request.device_id.clone();
    let laptop = tempfile::tempdir().unwrap();
    std::thread::scope(|threads| {
        let registry = front.registry();
        let confirming = threads.spawn(|| site.service.decide(&id, true));
        std::thread::sleep(expires.left() + STEP / 20);
        drop(registry);
        confirming.join().unwrap().unwrap();
    });
    assert!(pending.wait(laptop.path()).is_ok());
    assert_eq!(site.status().devices.len(), 1);
}

#[test]
fn a_stranger_who_knows_the_key_gets_one_small_stream_and_a_device_gets_what_it_needs() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    site.configure(serde_json::json!({"relay": relay.address}));
    let server: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
    let paths = Paths {
        only: Some(vec![server]),
        ..Paths::default()
    };
    site.start(paths).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let relay_only = Paths {
        only: Some(Vec::new()),
        ..Paths::default()
    };
    let link = site.open();
    let pending = Device::generate()
        .unwrap()
        .begin_through(&link, "Laptop", &relay_only)
        .unwrap();
    let id = pending.request.device_id.clone();
    site.service.decide(&id, true).unwrap();
    let entry = pending.wait(laptop.path()).unwrap();

    let address: paneflow_relay_protocol::RelayAddress = relay.address.parse().unwrap();
    let space = address.server_space(&site.identity());
    let local = Paths {
        only: Some(vec!["127.0.0.1:0".parse().unwrap()]),
        ..Paths::default()
    };
    let entrance = quic::Entrance {
        seed: [9; 32],
        space: &space,
        token: None,
        discovery: None,
        protocol: quic::API,
        paths: &local,
        takes_calls: false,
    };
    let target = quic::address(site.identity().as_bytes(), &space)
        .unwrap()
        .with_ip_addr(server);
    let (_endpoint, connection) = quic::within(PATIENCE, async {
        let endpoint = entrance.bind().await?;
        loop {
            if let Ok(connection) = endpoint.connect(target.clone(), quic::API).await {
                return Ok((endpoint, connection));
            }
            tokio::time::sleep(STEP / 100).await;
        }
    })
    .unwrap();
    let only = quic::Stream::open(connection.clone(), PATIENCE).unwrap();
    let another = quic::Stream::open(connection, Duration::from_millis(500));
    assert_eq!(another.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert!(ask(&only).starts_with("HTTP/1.1 403"));

    let tunnels = Tunnels::through(relay_only);
    let stream = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .unwrap();
    let body = "x".repeat(900 * 1024);
    let call = format!(
        "POST /api/call HTTP/1.1\r\nHost: pair.invalid\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    assert!(answer_to(&*stream, call.as_bytes()).starts_with("HTTP/1.1 400"));
}

#[test]
fn a_server_that_stops_ends_its_tunnels_and_opens_no_other() {
    let (_relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    let tunnels = Tunnels::default();
    let stream = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .unwrap();
    tunnels.close();
    assert!(is_cut(&*stream));
    let refusal = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .err()
        .unwrap();
    assert_eq!(refusal.code, ErrorCode::Conflict);
}

#[test]
fn a_closed_network_opens_no_connection_to_a_relay_or_through_it() {
    let (relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    let paths = Paths::default();
    paths.network.close_for_good();
    let tunnels = Tunnels::through(paths.clone());
    assert!(
        tunnels
            .dial(laptop.path(), &entry.fingerprint(), ())
            .is_err()
    );
    assert_eq!(
        relay::http(&paths).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let address: paneflow_relay_protocol::RelayAddress = relay.address.parse().unwrap();
    let entrance = quic::Entrance {
        seed: [9; 32],
        space: &address.server_space(&site.identity()),
        token: None,
        discovery: None,
        protocol: quic::API,
        paths: &paths,
        takes_calls: true,
    };
    let bound = quic::within(PATIENCE, entrance.bind());
    assert_eq!(bound.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn a_relay_name_is_asked_only_of_the_name_servers_of_this_machine() {
    let resolver = format!("{:?}", quic::resolver());
    assert!(resolver.contains("use_system_defaults: true"), "{resolver}");
    assert!(resolver.contains("fallback_mode: Never"), "{resolver}");
    assert!(resolver.contains("nameservers: []"), "{resolver}");
}

#[test]
fn a_relay_that_refuses_the_device_ends_the_tunnel_instead_of_being_asked_again() {
    let (relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    let tunnels = Tunnels::default();
    let stream = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .unwrap();
    let front = Arc::clone(&site.service.listener().as_ref().unwrap().front);
    front.wanted.send_modify(|wanted| {
        wanted.devices = [paneflow_relay_protocol::Identity::new([7; 32])].into();
        wanted.round += 1;
    });
    let connection = tunnels.connection(&entry.fingerprint());
    eventually("the client gives up", || {
        connection.close_reason().is_some()
    });
    assert!(is_cut(&*stream));
    let refusal = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .err()
        .unwrap();
    assert_eq!(refusal.status, 403);
    assert!(!refusal.message.contains(&relay.address));
}

#[test]
fn the_tunnel_closes_five_minutes_after_its_last_connection_and_when_the_pairing_goes() {
    let (_relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    let ahead = Arc::new(AtomicU64::new(0));
    let reading = Arc::clone(&ahead);
    let tunnels = Tunnels::through(Paths {
        clock: Clock::reading(move || Duration::from_secs(reading.load(Ordering::Acquire))),
        ..Paths::default()
    });
    let at = |seconds| {
        ahead.store(seconds, Ordering::Release);
        tunnels.sweep();
        tunnels.open_tunnels()
    };
    let dial = || {
        tunnels
            .dial(laptop.path(), &entry.fingerprint(), ())
            .unwrap()
    };
    let (first, second) = (dial(), dial());
    let connection = tunnels.connection(&entry.fingerprint());
    drop(first);
    assert_eq!(at(1000), 1);
    drop(second);
    assert_eq!(at(1299), 1);
    assert!(connection.close_reason().is_none());
    let third = dial();
    assert_eq!(
        tunnels.connection(&entry.fingerprint()).stable_id(),
        connection.stable_id()
    );
    assert_eq!(at(2000), 1);
    drop(third);
    assert_eq!(at(2299), 1);
    assert_eq!(at(2300), 0);
    assert!(connection.close_reason().is_some());

    let held = dial();
    let connection = tunnels.connection(&entry.fingerprint());
    std::fs::remove_file(paneflow_home::pairing_dir_in(laptop.path()).join(entry.fingerprint()))
        .unwrap();
    at(2329);
    assert!(connection.close_reason().is_none());
    at(2330);
    assert!(connection.close_reason().is_some());
    assert!(is_cut(&*held));
    let unknown = tunnels
        .dial(laptop.path(), &entry.fingerprint(), ())
        .err()
        .unwrap();
    assert_eq!(unknown.status, 404);
}

#[test]
fn a_pairing_made_before_the_relay_learns_the_full_key_directly_and_then_uses_the_relay() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    let address = format!("127.0.0.1:{}", free_port());
    site.configure(serde_json::json!({"listen": [address]}));
    site.start(Paths::default()).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    let fingerprint = entry.fingerprint();
    let of = |entry: &Entry| Credentials {
        server: None,
        relay: None,
        ..entry.credentials.clone()
    };
    let saved = |home: &TempDir| Entry::load(home.path(), &fingerprint).unwrap();
    let as_written_before = serde_json::json!({
        "addresses": address,
        "pin": entry.credentials.pin,
        "name": "Studio",
        "key": entry.credentials.key,
    });
    registry::save(laptop.path(), &fingerprint, &as_written_before).unwrap();
    assert!(saved(&laptop).credentials == of(&entry));
    let registry = paneflow_home::pairing_dir_in(site.home.path()).join("server");
    let mut identity: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&registry).unwrap()).unwrap();
    identity.as_object_mut().unwrap().remove("paired_at");
    site.service.stop();
    std::fs::write(&registry, identity.to_string()).unwrap();

    let help = |endpoint: paneflow_wire::Endpoint| {
        paneflow_wire::client::get(endpoint, "/api/help", PATIENCE)
            .unwrap()
            .status
    };
    site.start(Paths::default()).unwrap();
    assert_eq!(site.status().devices[0].paired_at, None);
    assert_eq!(help(saved(&laptop).endpoint().unwrap()), 200);
    let key = *site.identity().as_bytes();
    assert_eq!(saved(&laptop).credentials.server, Some(key));
    assert_eq!(saved(&laptop).relay_address(), None);
    let tunnels = Tunnels::default();
    let refusal = tunnels.dial(laptop.path(), &fingerprint, ()).err().unwrap();
    assert_eq!(refusal.code, ErrorCode::NotSupported);

    site.configure(serde_json::json!({"listen": [address], "relay": relay.address}));
    site.start(Paths::default()).unwrap();
    assert_eq!(help(saved(&laptop).endpoint().unwrap()), 200);
    assert_eq!(
        saved(&laptop).credentials.relay.map(|route| route.address),
        Some(relay.address.clone())
    );
    assert_eq!(saved(&laptop).addresses(), [format!("wss://{address}")]);
    let through = tunnels.dial(laptop.path(), &fingerprint, ()).unwrap();
    assert!(ask(&*through).starts_with("HTTP/1.1 200"));
}

#[test]
fn a_host_out_of_reach_is_reached_through_the_local_server_and_its_refusal_is_passed_on() {
    let (_relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let (mut entry, id) = site.pair(&laptop, &Paths::default());
    entry.credentials.addresses = format!("127.0.0.1:{}", free_port());
    registry::save(laptop.path(), &entry.fingerprint(), &entry.credentials).unwrap();
    let tunnels = Arc::new(Tunnels::default());
    let (home, dialer) = (laptop.path().to_owned(), Arc::clone(&tunnels));
    let door = FrontDoor::new(Default::default()).tunnel(
        DIAL_PATH,
        Arc::new(move |head, _| {
            dialer.dial(
                &home,
                head.query.as_deref().unwrap().split_once('=').unwrap().1,
                (),
            )
        }),
    );
    let path = paneflow_home::host_endpoint_path(laptop.path());
    let listener = crate::server::bind_owner_only(&path, "paneflow-host").unwrap();
    std::thread::spawn(move || {
        use interprocess::local_socket::traits::Listener;
        while let Ok(stream) = listener.accept() {
            let door = door.clone();
            std::thread::spawn(move || door.serve(Duplex::accepted(stream, Vec::new()).unwrap()));
        }
    });
    let host = paneflow_api::methods::hosts::Host {
        id: format!("{PAIRED_PREFIX}{}", entry.fingerprint()),
        label: "Studio".into(),
        endpoints: entry.addresses(),
        ..Default::default()
    };
    let questions = crate::ssh::Questions::unattended();
    let connect = || {
        crate::remote::connect(&host, laptop.path(), &questions, |endpoint| {
            paneflow_wire::client::get(endpoint, "/api/help", PATIENCE)
                .map_err(|error| error.to_string())
        })
    };
    let (answer, address, failures) = connect().unwrap();
    assert_eq!(answer.status, 200);
    assert_eq!(Some(address), entry.relay_address());
    assert_eq!(failures.len(), 1);
    site.service.remove(site.home.path(), &id).unwrap();
    eventually("the refusal is passed on", || {
        connect().is_ok_and(|(answer, ..)| answer.refuses_an_unpaired_device())
    });
}

#[test]
fn an_unknown_relay_is_named_in_the_status_while_direct_pairing_still_works() {
    let site = Site::new();
    let unknown = format!("{}.invalid", "a".repeat(64));
    let relay = format!("https://{unknown}/");
    site.configure(serde_json::json!({"relay": relay}));
    site.start(Paths::default()).unwrap();
    let error = site.service.invite(None, PATIENCE).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains(&unknown), "{error}");
    assert_eq!(site.status().open_until, None);

    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"], "relay": relay}));
    site.start(Paths::default()).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    assert!(entry.addresses()[0].starts_with("wss://127.0.0.1:"));
    let status = site.status();
    assert_eq!(status.state, PairingState::On);
    assert!(status.error.unwrap().contains(&unknown));

    site.configure(serde_json::json!({"relay": "http://relay.example.com/"}));
    let error = site.start(Paths::default()).unwrap_err();
    assert!(
        error.message.starts_with("server.pairing.relay: "),
        "{error}"
    );
    let status = site.status();
    assert_eq!(status.state, PairingState::Starting);
    assert_eq!(status.error, Some(error.message));
}

#[test]
fn a_server_comes_back_by_itself_after_its_relay_does_and_a_stopped_one_does_not_answer() {
    let (mut relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &Paths::default());
    relay.stop();
    eventually("the server says so", || {
        let status = site.status();
        status.state == PairingState::Starting && status.error.is_some()
    });
    let tunnels = Tunnels::default();
    let dial = || tunnels.dial(laptop.path(), &entry.fingerprint(), ());
    assert_eq!(dial().err().unwrap().status, 502);
    relay.start();
    eventually("the server is back", || {
        site.status().state == PairingState::On
    });
    assert!(ask(&*dial().unwrap()).starts_with("HTTP/1.1 200"));

    site.service.stop();
    let unanswered = Tunnels::default()
        .dial(laptop.path(), &entry.fingerprint(), ())
        .err()
        .unwrap();
    assert_eq!(unanswered.code, ErrorCode::Timeout);
}

impl Site {
    fn set_relay(&self, address: Option<&str>) -> Result<PairingStatus, ApiError> {
        let target = (Arc::downgrade(&self.host), Arc::new(AtomicBool::new(false)));
        self.service
            .set_relay(self.home.path(), address, Some(target))
    }

    fn file(&self) -> String {
        std::fs::read_to_string(paneflow_home::config_path_in(self.home.path())).unwrap()
    }
}

#[test]
fn a_relay_is_set_checked_and_removed_without_touching_the_other_settings() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    let settings = "{\n  \"theme\": \"dark\",\n  \"editor\": \"zed\"\n}";
    std::fs::write(paneflow_home::config_path_in(site.home.path()), settings).unwrap();
    assert_eq!(site.status(), PairingStatus::default());
    assert!(
        site.service
            .open(site.home.path(), None, None)
            .unwrap_err()
            .message
            .starts_with("Set a relay first")
    );

    for (address, reason) in [
        ("", "It looks like https://"),
        ("relay.example.com", "It looks like https://"),
        ("https://relay.example.com/path", "It looks like https://"),
        ("http://relay.example.com/", "must start with https://"),
        ("http://192.168.1.20:8080/", "must start with https://"),
    ] {
        let refusal = site.set_relay(Some(address)).unwrap_err();
        assert_eq!(refusal.code, ErrorCode::BadRequest, "{address}");
        assert!(refusal.message.contains(reason), "{address}: {refusal}");
        assert_eq!(site.file(), settings, "{address}");
    }

    let seen = |status: PairingStatus| {
        let relay = status.relay.unwrap();
        (relay.state, relay.error.unwrap_or_default())
    };
    let (state, reason) = seen(site.set_relay(Some(&relay.address)).unwrap());
    assert_eq!(state, RelayState::Failed);
    assert!(reason.starts_with("Could not reach the relay"), "{reason}");
    assert!(site.file().contains(&relay.address));

    let config = Config::read(&relay.folder.path().join("relay.toml")).unwrap();
    let mut list = AccessList::default();
    list.allow(Identity::new([0; 32]), "somebody").unwrap();
    list.write(config.servers()).unwrap();
    relay.start();
    let refused = site.set_relay(Some(&relay.address)).unwrap();
    let server = refused.relay.as_ref().unwrap().server_id.clone().unwrap();
    let (state, reason) = seen(refused);
    assert_eq!(state, RelayState::NotAllowed);
    assert!(reason.ends_with("does not allow this server."), "{reason}");

    relay.stop();
    list.allow(server.parse().unwrap(), "studio").unwrap();
    list.write(config.servers()).unwrap();
    relay.start();
    let padded = format!(" {} ", relay.address);
    let ready = site.set_relay(Some(&padded)).unwrap();
    assert_eq!(ready.state, PairingState::Off);
    assert_eq!(seen(ready), (RelayState::Ready, String::new()));
    let link = site.open();
    assert_eq!(seen(site.status()).0, RelayState::Connected);

    let removed = site.set_relay(None).unwrap();
    assert_eq!(removed, PairingStatus::default());
    assert_eq!(site.file(), settings);
    assert!(ask_to_pair(&link).is_err());
}

#[test]
fn a_person_reads_which_obstacle_keeps_the_relay_out_of_reach() {
    let site = Site::new();
    let reason = |address: &str| {
        let status = site.set_relay(Some(address)).unwrap();
        status.relay.unwrap().error.unwrap()
    };

    let unknown = reason("https://relay.invalid/");
    assert_eq!(
        unknown,
        "Could not reach the relay relay.invalid. No computer has this name. Check its address, and that this computer is online."
    );

    for answer in ["HTTP/1.1 400 Bad Request\r\n\r\n", ""] {
        let service = TcpListener::bind("127.0.0.1:0").unwrap();
        let name = service.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for stream in service.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        assert_eq!(
            reason(&format!("https://{name}/")),
            format!(
                "Could not reach the relay {name}. What answers there does not use a secure connection (HTTPS). Check its address."
            )
        );
    }

    let mut relay = LocalRelay::new(true);
    let name = relay.address.trim_start_matches("https://");
    let name = name.trim_end_matches('/').to_owned();
    assert_eq!(
        reason(&relay.address),
        format!(
            "Could not reach the relay {name}. Nothing answers there. Check that it is running."
        )
    );

    relay.serve_for(&site);
    assert_eq!(
        reason(&relay.address),
        format!(
            "Could not reach the relay {name}. This computer does not trust its certificate. The relay needs one from a public certificate authority."
        )
    );
}

fn ask_to_pair(link: &str) -> Result<Pending, String> {
    super::ask(link, "Laptop")
}

#[test]
fn a_relay_that_refuses_the_server_is_asked_once_until_someone_asks_again() {
    let stand_in = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", stand_in.local_addr().unwrap());
    let asked = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in stand_in.incoming() {
            let mut stream = stream.unwrap();
            count.fetch_add(1, Ordering::AcqRel);
            let _ = stream.read(&mut [0; 4096]);
            let body = serde_json::to_string(&paneflow_relay_protocol::Answer {
                refused: Some(paneflow_relay_protocol::Refusal::ServerNotAllowed),
                renew_ms: 1000,
                clock_ms: 0,
                discovery_port: None,
            })
            .unwrap();
            let _ = write!(
                stream,
                "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let site = Site::new();
    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"]}));
    site.start(Paths::default()).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    site.pair(&laptop, &Paths::default());
    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"], "relay": address}));
    site.start(Paths::default()).unwrap();
    let state = || site.status().relay.unwrap().state;
    eventually("the refusal is shown", || state() == RelayState::NotAllowed);
    let after_the_refusal = asked.load(Ordering::Acquire);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(asked.load(Ordering::Acquire), after_the_refusal);
    site.set_relay(Some(&address)).unwrap();
    assert!(asked.load(Ordering::Acquire) > after_the_refusal);
    assert_eq!(state(), RelayState::NotAllowed);
}

#[test]
fn a_device_reads_why_it_could_not_pair() {
    let (mut relay, site) = relayed();
    let laptop = tempfile::tempdir().unwrap();
    let why = |pending: Pending| {
        let error = pending.wait(laptop.path()).err().unwrap();
        error.to_string()
    };
    let expire = || {
        let listener = site.service.listener();
        let front = Arc::clone(&listener.as_ref().unwrap().front);
        drop(listener);
        front.window().as_mut().unwrap().expires = Clock::default().after(Duration::ZERO);
    };

    for damaged in ["", "https://relay.example.com/", "paneflow://pair?a="] {
        let reason = ask_to_pair(damaged).err().unwrap();
        assert!(reason.contains("not a valid pairing link"), "{reason}");
    }

    let link = site.open();
    let pending = ask_to_pair(&link).unwrap();
    let id = pending.request.device_id.clone();
    site.service.decide(&id, false).unwrap();
    assert_eq!(why(pending), "The other computer declined this request.");

    let link = site.open();
    expire();
    let reason = ask_to_pair(&link).err().unwrap();
    assert!(reason.contains("has expired"), "{reason}");

    let link = site.open();
    relay.stop();
    let reason = ask_to_pair(&link).err().unwrap();
    assert!(
        reason.starts_with("Could not reach the relay 127.0.0.1:")
            && reason.ends_with("Nothing answers there. Check that it is running."),
        "{reason}"
    );
}

struct Gate {
    address: SocketAddr,
    is_shut: Arc<AtomicBool>,
}

impl Gate {
    fn to(server: SocketAddr) -> Self {
        let outside = Arc::new(UdpSocket::bind("[::1]:0").unwrap());
        let inside = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let address = outside.local_addr().unwrap();
        let is_shut = Arc::new(AtomicBool::new(false));
        let guest = Arc::new(Mutex::new(None));
        let pump = |from: Arc<UdpSocket>, to: Arc<UdpSocket>, outward: bool| {
            let (is_shut, guest) = (Arc::clone(&is_shut), Arc::clone(&guest));
            std::thread::spawn(move || {
                let mut datagram = [0; 65_536];
                loop {
                    let Ok((count, sender)) = from.recv_from(&mut datagram) else {
                        continue;
                    };
                    let target = if outward {
                        *guest.lock().unwrap()
                    } else {
                        *guest.lock().unwrap() = Some(sender);
                        Some(server)
                    };
                    if let Some(target) = target
                        && !is_shut.load(Ordering::Acquire)
                    {
                        let _ = to.send_to(&datagram[..count], target);
                    }
                }
            });
        };
        pump(Arc::clone(&outside), Arc::clone(&inside), false);
        pump(inside, outside, true);
        Self { address, is_shut }
    }
}

#[test]
fn a_direct_path_is_taken_when_the_network_allows_it_and_the_relay_takes_over_after() {
    let mut relay = LocalRelay::new(true);
    let site = Site::new();
    relay.serve_for(&site);
    let server: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
    let gate = Gate::to(server);
    site.configure(serde_json::json!({"relay": relay.address}));
    let relay_only = Paths {
        only: Some(Vec::new()),
        seen_as: None,
        trust: relay.trust.clone(),
        ..Paths::default()
    };
    site.start(relay_only.clone()).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let (entry, _) = site.pair(&laptop, &relay_only);
    site.service.stop();
    site.start(Paths {
        only: Some(vec![server]),
        seen_as: Some(gate.address),
        ..relay_only.clone()
    })
    .unwrap();
    eventually("the server is back", || {
        site.status().state == PairingState::On
    });
    let paths = Paths {
        only: Some(vec!["[::1]:0".parse().unwrap()]),
        ..relay_only
    };
    assert!(matches!(
        entry.credentials.relay,
        Some(Route { discovery: Some(port), .. }) if port != client::DISCOVERY_PORT
    ));
    let tunnels = Tunnels::through(paths);
    let dial = || {
        tunnels
            .dial(laptop.path(), &entry.fingerprint(), ())
            .unwrap()
    };
    assert!(ask(&*dial()).starts_with("HTTP/1.1 200"));
    let connection = tunnels.connection(&entry.fingerprint());
    let is_direct = || {
        connection
            .paths()
            .iter()
            .any(|path| path.is_selected() && path.is_ip())
    };
    eventually("a direct path", is_direct);
    assert!(ask(&*dial()).starts_with("HTTP/1.1 200"));
    gate.is_shut.store(true, Ordering::Release);
    assert!(ask(&*dial()).starts_with("HTTP/1.1 200"));
    eventually("the relay again", || !is_direct());
    assert!(connection.close_reason().is_none());
}

#[test]
fn a_link_and_its_unanswered_request_end_after_five_minutes_spent_asleep() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    let asleep = Arc::new(AtomicU64::new(0));
    let (awake, slept) = (Instant::now(), Arc::clone(&asleep));
    let clock = Clock::reading(move || {
        awake.elapsed() + Duration::from_secs(slept.load(Ordering::Acquire))
    });
    let direct = serde_json::json!({"listen": ["127.0.0.1:0"]});
    let relayed = serde_json::json!({"relay": relay.address});
    for route in [direct, relayed] {
        site.configure(route);
        site.start(Paths {
            clock: clock.clone(),
            ..Paths::default()
        })
        .unwrap();
        let link = site.open();
        let front = Arc::clone(&site.service.listener().as_ref().unwrap().front);
        asleep.fetch_add(200, Ordering::AcqRel);
        assert!(site.status().open_until.is_some());
        if let Some(invite) = &front.wanted.borrow().invite {
            assert!(invite.access().remaining_ms <= 100_000);
        }
        let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
        let id = pending.request.device_id.clone();
        asleep.fetch_add(100, Ordering::AcqRel);
        assert_eq!(site.status().open_until, None);
        assert!(site.service.decide(&id, true).is_err());
        let laptop = tempfile::tempdir().unwrap();
        let begun = Instant::now();
        assert_eq!(
            pending.wait(laptop.path()).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(begun.elapsed() < PATIENCE);

        let unused = site.open();
        asleep.fetch_add(300, Ordering::AcqRel);
        let late = Device::generate().unwrap().begin(&unused, "Late");
        assert_eq!(late.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(site.status().devices, []);
    }
}

#[test]
fn strangers_who_stay_after_their_refusal_push_each_other_out_and_never_the_waiting_device() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    site.configure(serde_json::json!({"relay": relay.address}));
    let server: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
    site.start(Paths {
        only: Some(vec![server]),
        ..Paths::default()
    })
    .unwrap();
    let pending = Device::generate()
        .unwrap()
        .begin(&site.open(), "Laptop")
        .unwrap();
    let id = pending.request.device_id.clone();

    let address: paneflow_relay_protocol::RelayAddress = relay.address.parse().unwrap();
    let space = address.server_space(&site.identity());
    let local = Paths {
        only: Some(vec!["127.0.0.1:0".parse().unwrap()]),
        ..Paths::default()
    };
    let entrance = quic::Entrance {
        seed: [9; 32],
        space: &space,
        token: None,
        discovery: None,
        protocol: quic::PAIR,
        paths: &local,
        takes_calls: false,
    };
    let target = quic::address(site.identity().as_bytes(), &space)
        .unwrap()
        .with_ip_addr(server);
    let endpoint = quic::within(PATIENCE, entrance.bind()).unwrap();
    let key = *endpoint.id().as_bytes();
    let mut held = Vec::new();
    let mut refused = 0;
    let pushed_out = |held: &[(iroh::endpoint::Connection, quic::Stream)]| {
        held.iter().any(|(connection, _)| {
            matches!(
                connection.close_reason(),
                Some(iroh::endpoint::ConnectionError::ApplicationClosed(closed))
                    if closed.error_code == quic::ABANDONED
            )
        })
    };
    while held.len() < 400 && !pushed_out(&held) {
        let batch = quic::within(PATIENCE, async {
            let mut arriving = tokio::task::JoinSet::new();
            for _ in 0..12 {
                let (endpoint, target) = (endpoint.clone(), target.clone());
                arriving.spawn(async move { endpoint.connect(target, quic::PAIR).await });
            }
            Ok(arriving.join_all().await)
        });
        for connection in batch.unwrap().into_iter().flatten() {
            let Ok(mut stream) = quic::Stream::open(connection.clone(), PATIENCE) else {
                continue;
            };
            let guess = Message::Commit {
                token: [0; 16],
                key,
                name: "Stranger".into(),
                commitment: [0; 32],
            };
            let _ = send(&mut stream, guess);
            refused += usize::from(matches!(receive(&mut stream), Ok(Message::Refused)));
            held.push((connection, stream));
        }
    }
    assert!(pushed_out(&held), "{} connections stay open", held.len());
    assert!(refused > 100, "{refused}");
    site.service.decide(&id, true).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    assert!(pending.wait(laptop.path()).is_ok());
}

#[test]
fn silent_strangers_on_every_route_leave_the_invited_device_its_place() {
    let mut relay = LocalRelay::new(false);
    let site = Site::new();
    relay.serve_for(&site);
    let server: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
    let paths = Paths {
        only: Some(vec![server]),
        ..Paths::default()
    };
    site.configure(serde_json::json!({"listen": ["127.0.0.1:0"], "relay": relay.address}));
    site.start(paths).unwrap();
    let link = site.open();
    let invitation = client::Invitation::read(&link).unwrap();

    let address: paneflow_relay_protocol::RelayAddress = relay.address.parse().unwrap();
    let space = address.server_space(&site.identity());
    let local = Paths {
        only: Some(vec!["127.0.0.1:0".parse().unwrap()]),
        ..Paths::default()
    };
    let entrance = quic::Entrance {
        seed: [9; 32],
        space: &space,
        token: None,
        discovery: None,
        protocol: quic::PAIR,
        paths: &local,
        takes_calls: false,
    };
    let target = quic::address(site.identity().as_bytes(), &space)
        .unwrap()
        .with_ip_addr(server);
    let endpoint = quic::within(PATIENCE, entrance.bind()).unwrap();
    let mut over_udp = Vec::new();
    let mut over_tcp = Vec::new();
    for _ in 0..32 {
        let connection = quic::within(PATIENCE, async {
            let connected = endpoint.connect(target.clone(), quic::PAIR).await;
            connected.map_err(io::Error::other)
        });
        let stream = quic::Stream::open(connection.unwrap(), PATIENCE).unwrap();
        stream.send_all(&[0], PATIENCE).unwrap();
        over_udp.push(stream);
        let key = Device::generate().unwrap().0;
        let (addresses, pin) = (&invitation.addresses, invitation.pin);
        let mut stream = transport::connect(addresses, pin, &key, true, PATIENCE).unwrap();
        stream.write_all(&[0]).unwrap();
        stream.flush().unwrap();
        over_tcp.push(stream);
    }
    let through_the_relay = link.replace(&invitation.addresses, "");
    let pending = Device::generate()
        .unwrap()
        .begin(&through_the_relay, "Laptop")
        .unwrap();
    let late = Device::generate().unwrap().begin(&link, "Late");
    assert_eq!(late.err().unwrap().kind(), io::ErrorKind::AlreadyExists);
    let id = pending.request.device_id.clone();
    site.service.decide(&id, true).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    assert!(pending.wait(laptop.path()).is_ok());
}

#[test]
fn an_invited_device_cut_before_it_shows_its_link_tries_again_through_the_relay() {
    let (_relay, site) = relayed();
    let link = site.open();
    let invitation = client::Invitation::read(&link).unwrap();
    let lost = Device::generate().unwrap();
    drop(invitation.open(&lost.0, &Paths::default()).unwrap());
    let mut again = None;
    eventually("the second attempt is heard", || {
        again = Device::generate().unwrap().begin(&link, "Laptop").ok();
        again.is_some()
    });
    let pending = again.unwrap();
    let third = Device::generate().unwrap().begin(&link, "Third");
    assert!(third.is_err());
    let id = pending.request.device_id.clone();
    site.service.decide(&id, true).unwrap();
    let laptop = tempfile::tempdir().unwrap();
    assert!(pending.wait(laptop.path()).is_ok());
    assert_eq!(site.status().devices.len(), 1);
}
