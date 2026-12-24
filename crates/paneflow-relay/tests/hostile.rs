use crate::support::{
    Relay, Server, converse, delivers, eventually, free_port, hear, patiently, say,
};
use iroh_base::SecretKey;
use paneflow_relay_protocol::{MAX_DECLARATION_BYTES, Refusal};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

async fn is_closed(stream: &mut TcpStream, within: Duration) -> bool {
    let mut byte = [0];
    matches!(
        tokio::time::timeout(within, stream.read(&mut byte)).await,
        Ok(Ok(0) | Err(_))
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_strangers_fill_their_own_places_only_and_not_for_long() {
    let home = Server::new();
    let port = free_port();
    let relay = Relay::start_in_the_clear(
        &[&home],
        &format!("http://127.0.0.1:{port}/"),
        &format!("'127.0.0.1:{port}', '[::1]:{port}'"),
    );
    let mut silent = Vec::new();
    for _ in 0..40 {
        silent.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    }
    let mut open = Vec::new();
    for mut stream in silent {
        if !is_closed(&mut stream, Duration::from_millis(200)).await {
            open.push(stream);
        }
    }
    assert!((1..=32).contains(&open.len()), "{}", open.len());

    let neighbor = TcpStream::connect(("::1", port)).await.unwrap();
    let answer = converse(neighbor, b"GET /ping HTTP/1.1\r\nHost: relay\r\n\r\n").await;
    assert!(answer.unwrap().starts_with("HTTP/1.1 200"));

    for stream in &mut open {
        stream.write_all(b"GET /ping HTTP/1.1\r\n").await.unwrap();
    }
    for mut stream in open {
        patiently("a silent stranger is sent away", async {
            let mut answer = Vec::new();
            let _ = stream.read_to_end(&mut answer).await;
        })
        .await;
    }
    eventually("the places are free again", async || {
        relay.get("ping").await.is_ok()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn connected_devices_take_no_place_from_newcomers() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let devices: Vec<SecretKey> = (0..40).map(|_| SecretKey::generate()).collect();
    let declared: Vec<&SecretKey> = devices.iter().collect();
    home.declare(&relay, &declared).await;
    let mut links = Vec::new();
    for device in &devices {
        links.push(relay.device(&home, device).await.unwrap());
    }
    assert!(relay.get("ping").await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_and_malformed_requests_are_turned_away() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let is_served = |answer: std::io::Result<String>| {
        answer.is_ok_and(|answer| {
            answer.starts_with("HTTP/1.1 2") || answer.starts_with("HTTP/1.1 101")
        })
    };
    let long = "a".repeat(200 * 1024);
    let headers: String = (0..200).map(|n| format!("x-{n}: y\r\n")).collect();
    for request in [
        format!("GET /{long} HTTP/1.1\r\nHost: relay\r\n\r\n"),
        format!("GET /ping HTTP/1.1\r\nHost: {long}\r\n\r\n"),
        format!("GET /ping HTTP/1.1\r\n{headers}\r\n"),
        "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".into(),
        "GET /relay HTTP/1.1\r\nHost: relay\r\n\r\n".into(),
        "DELETE /v1/declaration HTTP/1.1\r\nHost: relay\r\n\r\n".into(),
    ] {
        let shown = request[..request.len().min(60)].to_owned();
        assert!(!is_served(relay.send(request.as_bytes()).await), "{shown}");
    }
    assert!(!is_served(relay.post(&long).await));
    assert!(!is_served(
        relay.post(&"a".repeat(MAX_DECLARATION_BYTES)).await
    ));

    let own = format!("s/{}/relay", home.identity().hex());
    home.declare(&relay, &[]).await;
    let answer = relay.get(&own).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    let unknown = format!("s/{}/relay", Server::new().identity().hex());
    let answer = relay.get(&unknown).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
    assert!(is_served(relay.get("ping").await));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declaration_cannot_be_replayed_or_taken_to_another_relay() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let other = Relay::start(&[&home]);
    let sealed = home.sealed(&relay, &[], None);
    let refusal = |answer: String| crate::support::answer(&answer).refused;
    assert_eq!(refusal(relay.post(&sealed).await.unwrap()), None);
    assert_eq!(
        refusal(relay.post(&sealed).await.unwrap()),
        Some(Refusal::Replayed)
    );
    assert_eq!(
        refusal(other.post(&sealed).await.unwrap()),
        Some(Refusal::WrongRelay)
    );
}

#[cfg(not(target_os = "macos"))]
async fn connect_from(source: [u8; 4], port: u16) -> std::io::Result<TcpStream> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.bind((source, 0).into())?;
    socket.connect(([127, 0, 0, 1], port).into()).await
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn more_addresses_than_places_do_not_push_out_a_known_server() {
    crate::support::allow_many_sockets();
    let home = Server::new();
    let port = free_port();
    let relay = Relay::start_in_the_clear(
        &[&home],
        &format!("http://127.0.0.1:{port}/"),
        &format!("'127.0.0.1:{port}'"),
    );
    home.declare(&relay, &[]).await;
    let known = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut crowd = Vec::new();
    for number in 0..1200_u16 {
        let [high, low] = number.to_be_bytes();
        crowd.push(connect_from([127, 0, 10 + high, low], port).await.unwrap());
    }
    assert!(is_closed(&mut crowd[0], crate::support::PATIENCE).await);
    let answer = converse(known, b"GET /ping HTTP/1.1\r\nHost: relay\r\n\r\n").await;
    assert!(answer.unwrap().starts_with("HTTP/1.1 200"));
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_crowd_of_silent_strangers_keeps_no_one_out() {
    crate::support::allow_many_sockets();
    let home = Server::new();
    let port = free_port();
    let relay = Relay::start_in_the_clear(
        &[&home],
        &format!("http://127.0.0.1:{port}/"),
        &format!("'127.0.0.1:{port}'"),
    );
    let (phone, laptop) = (SecretKey::generate(), SecretKey::generate());
    home.declare(&relay, &[&phone]).await;
    let mut server = relay.server(&home).await;
    let mut established = relay.device(&home, &phone).await.unwrap();

    let mut crowd = tokio::task::JoinSet::new();
    let (arrived, mut arrivals) = tokio::sync::mpsc::unbounded_channel();
    for source in 1..=48 {
        for _ in 0..32 {
            let arrived = arrived.clone();
            crowd.spawn(async move {
                loop {
                    if let Ok(mut stream) = connect_from([127, 0, 1, source], port).await {
                        let _ = arrived.send(());
                        let _ = stream.read(&mut [0]).await;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
    }
    patiently("the crowd fills the relay", async {
        for _ in 0..48 * 32 {
            arrivals.recv().await;
        }
    })
    .await;

    let newcomer = connect_from([127, 0, 2, 1], port).await.unwrap();
    let answer = converse(newcomer, b"GET /ping HTTP/1.1\r\nHost: relay\r\n\r\n").await;
    assert!(answer.unwrap().starts_with("HTTP/1.1 200"));
    for _ in 0..10 {
        let answer = home.declare(&relay, &[&phone, &laptop]).await;
        assert_eq!(answer.refused, None);
    }
    delivers(&mut established, &home.key, &mut server, b"still here").await;
    let mut added = relay.device(&home, &laptop).await.unwrap();
    delivers(&mut added, &home.key, &mut server, b"welcome").await;
    home.declare(&relay, &[&laptop]).await;
    assert!(crate::support::is_cut(&mut established).await);
    delivers(&mut added, &home.key, &mut server, b"removed").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_that_stop_reading_do_not_swell_the_relay() {
    let (home, neighbor) = (Server::new(), Server::new());
    let port = free_port();
    let relay = Relay::start_in_the_clear(
        &[&home, &neighbor],
        &format!("http://127.0.0.1:{port}/"),
        &format!("'127.0.0.1:{port}'"),
    );
    let devices: Vec<SecretKey> = (0..100).map(|_| SecretKey::generate()).collect();
    let phone = SecretKey::generate();
    home.declare(&relay, &devices.iter().collect::<Vec<_>>())
        .await;
    let mut server = relay.server(&home).await;
    let mut stalled = Vec::new();
    for device in &devices {
        stalled.push(relay.device(&home, device).await.unwrap());
    }
    let before = relay.memory();
    let message = vec![1; 60 * 1024];
    for _ in 0..50 {
        for device in &devices {
            say(&mut server, device, &message).await;
        }
        say(&mut server, &home.key, b"a round").await;
        patiently("the relay has read the round", hear(&mut server)).await;
    }
    let swollen = relay.memory().saturating_sub(before) >> 20;
    assert!(swollen < 150, "{swollen} MiB");
    neighbor.declare(&relay, &[&phone]).await;
    let mut other_server = relay.server(&neighbor).await;
    let mut other_device = relay.device(&neighbor, &phone).await.unwrap();
    delivers(&mut other_device, &neighbor.key, &mut other_server, b"hi").await;
    delivers(&mut other_server, &phone, &mut other_device, b"hello").await;
    drop(stalled);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_quic_version_gets_no_answer() {
    let relay = Relay::start(&[&Server::new()]);
    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut packet = vec![0; 1200];
    packet[..5].copy_from_slice(&[0xc0, 9, 9, 9, 9]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(1) {
        let place = ("127.0.0.1", relay.discovery);
        stranger.send_to(&packet, place).await.unwrap();
        let mut answer = [0; 2000];
        let heard = stranger.recv_from(&mut answer);
        let heard = tokio::time::timeout(Duration::from_millis(50), heard).await;
        assert!(!matches!(heard, Ok(Ok(_))));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_learns_where_devices_ask_for_their_address() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let answer = home.declare(&relay, &[]).await;
    assert_eq!(answer.discovery_port, Some(relay.discovery));
    let port = free_port();
    let relay = Relay::start_in_the_clear(
        &[&home],
        &format!("http://127.0.0.1:{port}/"),
        &format!("'127.0.0.1:{port}'"),
    );
    assert_eq!(home.declare(&relay, &[]).await.discovery_port, None);
}
