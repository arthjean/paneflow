use crate::support::{Relay, Server, delivers, free_port, patiently};
use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, RelayConfig, RelayMap, RelayMode};
use iroh_base::{RelayUrl, SecretKey};
use paneflow_relay_protocol::{PAIRING_LIFETIME, PairingSecret};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const WITNESS: &[u8] = b"witness: what a terminal shows stays between its two ends";
const PROTOCOL: &[u8] = b"paneflow-relay-test";

async fn endpoint(relay: &Relay, server: &Server, key: &SecretKey) -> (Endpoint, RelayUrl) {
    let space: RelayUrl = relay
        .address
        .server_space(&server.identity())
        .parse()
        .unwrap();
    let mut probes = iroh::NetReportConfig::default();
    probes.captive_portal_check = false;
    let map = RelayMap::from_iter([Arc::new(RelayConfig::new(space.clone(), None))]);
    let transport = QuicTransportConfig::builder()
        .max_idle_timeout(Some(Duration::from_secs(90).try_into().unwrap()))
        .build();
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(key.clone())
        .alpns(vec![PROTOCOL.to_vec()])
        .clear_address_lookup()
        .min_relay_protocol_version(iroh::RelayProtocolVersion::V3)
        .net_report_config(probes)
        .transport_config(transport)
        .clear_ip_transports()
        .relay_mode(RelayMode::Custom(map))
        .ca_tls_config(relay.authority.trusted())
        .bind()
        .await
        .unwrap();
    (endpoint, space)
}

async fn echo(server: Endpoint) {
    while let Some(incoming) = server.accept().await {
        let Ok(connection) = incoming.await else {
            continue;
        };
        tokio::spawn(async move {
            while let Ok((mut send, mut receive)) = connection.accept_bi().await {
                let Ok(heard) = receive.read_to_end(64 * 1024).await else {
                    return;
                };
                if send.write_all(&heard).await.is_err() || send.finish().is_err() {
                    return;
                }
            }
        });
    }
}

async fn is_echoed(connection: &Connection, content: &[u8]) {
    let (mut send, mut receive) = connection.open_bi().await.unwrap();
    send.write_all(content).await.unwrap();
    send.finish().unwrap();
    let heard = patiently("an echo", receive.read_to_end(64 * 1024)).await;
    assert_eq!(heard.unwrap(), content);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_survives_a_restart_of_the_relay() {
    let home = Server::new();
    let mut relay = Relay::start(&[&home]);
    let phone = SecretKey::generate();
    home.declare(&relay, &[&phone]).await;
    let (server, _) = endpoint(&relay, &home, &home.key).await;
    tokio::spawn(echo(server.clone()));
    let (device, space) = endpoint(&relay, &home, &phone).await;
    let target = EndpointAddr::new(home.key.public()).with_relay_url(space);
    let connection = patiently("a connection", device.connect(target, PROTOCOL))
        .await
        .unwrap();
    is_echoed(&connection, b"before").await;

    relay.restart();
    assert_eq!(home.declare(&relay, &[&phone]).await.refused, None);
    is_echoed(&connection, b"after").await;
}

struct Tap {
    port: u16,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Tap {
    async fn before(relay: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let all = seen.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let relay = TcpStream::connect(("127.0.0.1", relay)).await.unwrap();
                let (from_client, to_client) = client.into_split();
                let (from_relay, to_relay) = relay.into_split();
                tokio::spawn(copy(from_client, to_relay, all.clone()));
                tokio::spawn(copy(from_relay, to_client, all.clone()));
            }
        });
        Self { port, seen }
    }

    fn shows(&self, text: &[u8]) -> bool {
        let unmasked = masked_trace(text);
        self.seen.lock().unwrap().iter().any(|flow| {
            flow.windows(text.len()).any(|part| part == text)
                || masked_trace(flow)
                    .windows(unmasked.len())
                    .any(|part| part == unmasked)
        })
    }
}

fn masked_trace(bytes: &[u8]) -> Vec<u8> {
    bytes.windows(5).map(|part| part[0] ^ part[4]).collect()
}

async fn copy(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    all: Arc<Mutex<Vec<Vec<u8>>>>,
) {
    let flow = {
        let mut all = all.lock().unwrap();
        all.push(Vec::new());
        all.len() - 1
    };
    let mut buffer = vec![0; 64 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        all.lock().unwrap()[flow].extend_from_slice(&buffer[..count]);
        if to.write_all(&buffer[..count]).await.is_err() {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_never_sees_what_a_session_says() {
    let home = Server::new();
    let port = free_port();
    let tap = Tap::before(port).await;
    let relay = Relay::start_in_the_clear(
        &[&home],
        &format!("http://127.0.0.1:{}/", tap.port),
        &format!("'127.0.0.1:{port}'"),
    );
    let (phone, laptop) = (SecretKey::generate(), SecretKey::generate());
    home.declare(&relay, &[&phone, &laptop]).await;
    let (server, _) = endpoint(&relay, &home, &home.key).await;
    tokio::spawn(echo(server.clone()));
    let (device, space) = endpoint(&relay, &home, &phone).await;
    let target = EndpointAddr::new(home.key.public()).with_relay_url(space);
    let connection = patiently("a connection", device.connect(target, PROTOCOL))
        .await
        .unwrap();
    is_echoed(&connection, &WITNESS.repeat(20)).await;
    assert!(tap.shows(b"iroh-relay-v3"));
    assert!(!tap.shows(WITNESS));

    server.close().await;
    device.close().await;
    let mut in_the_clear = relay.server(&home).await;
    let mut on_laptop = relay.device(&home, &laptop).await.unwrap();
    delivers(&mut on_laptop, &home.key, &mut in_the_clear, WITNESS).await;
    assert!(tap.shows(WITNESS));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_log_names_no_secret_and_no_device() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let (phone, guest) = (SecretKey::generate(), SecretKey::generate());
    let secret = PairingSecret::generate().unwrap();
    let pairing = Some((&secret, PAIRING_LIFETIME));
    home.declare_pairing(&relay, &[&phone], pairing).await;
    let space = relay
        .address
        .pairing_space(&home.identity(), &secret.access());
    let token = secret.token();
    let mut server = relay.server(&home).await;
    let mut on_phone = relay.device(&home, &phone).await.unwrap();
    delivers(&mut on_phone, &home.key, &mut server, WITNESS).await;
    drop(relay.link(&space, &guest, Some(&token)).await.unwrap());
    home.declare(&relay, &[]).await;

    crate::support::eventually("the removal is logged", async || {
        relay.log().contains("removed") && relay.log().contains("(pairing): closed")
    })
    .await;
    let log = relay.log().to_lowercase();
    let access = space.trim_end_matches('/').rsplit('/').next().unwrap();
    for hidden in [
        token.to_lowercase(),
        access.to_owned(),
        home.identity().hex(),
        phone.public().to_string(),
        guest.public().to_string(),
        String::from_utf8_lossy(WITNESS).into_owned(),
    ] {
        assert!(!log.contains(&hidden), "{log}");
    }
}
