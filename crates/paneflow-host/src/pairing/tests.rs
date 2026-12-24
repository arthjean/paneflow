#![allow(clippy::unwrap_used)]
use super::*;

#[test]
fn hashlib_vectors_cover_each_input_and_leading_zeroes() {
    let expected = ["002229", "543406", "831036", "838997", "297221", "510088"];
    for (changed, expected) in expected.into_iter().enumerate() {
        let b = |i: u8| i + u8::from(usize::from(i) + 1 == changed);
        let key = [b(1); 32];
        let nonce = [b(2); 32];
        let expected_hash = match changed {
            2 => "f615b908b4fdc7a14e369ab6a16e753771c5809b0728b4d8b7383df6aa77f133",
            3 => "095ea6d9d012542fb10beaf2d84ec6784575a5dae2ddbd51f5d225dd35f20973",
            _ => "902a9f60c8f1a100e033cefeedb8c14fa1a6d166917b8651a196ec542f1828de",
        };
        assert_eq!(&device_id(commitment(key, nonce))[8..], expected_hash);
        assert_eq!(
            code([b(0); 32], key, nonce, [b(3); 32], [b(4); 16]),
            expected
        );
    }
}

fn open(service: &Service, dir: &tempfile::TempDir) -> String {
    service.open(dir.path(), Some("Test"), None).unwrap().link
}

fn setup() -> (Service, tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        paneflow_home::config_path_in(dir.path()),
        r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
    )
    .unwrap();
    let service = Service::default();
    let link = open(&service, &dir);
    (service, dir, link)
}

#[test]
fn wrong_pin_never_presents_the_token_and_expiration_refuses_a_fresh_link() {
    let (service, dir, link) = setup();
    let device = Device::generate().unwrap();
    let (head, rest) = link.split_once("&k=").unwrap();
    let (pin, tail) = rest.split_once("&n=").unwrap();
    assert_eq!(pin.len(), 43);
    assert_eq!(tail.split_once("&t=").unwrap().1.len(), 22);
    let wrong = format!("{head}&k={}&n={tail}", BASE64.encode([0; 32]));
    assert_eq!(
        device.request(&wrong, "Test").unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    device.request(&link, "Test").unwrap();
    let link = open(&service, &dir);
    let front = Arc::clone(&service.listener().as_ref().unwrap().front);
    assert_eq!(LIFETIME, Duration::from_secs(300));
    front.window().as_mut().unwrap().expires = clock::Clock::default().after(Duration::ZERO);
    assert_eq!(
        device.request(&link, "Test").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(service.status(dir.path()).request.is_none());
}

#[test]
fn a_server_that_keeps_administrator_rights_never_pairs() {
    let (_, dir, _) = setup();
    let service = Service::default();
    service.network.close_for_good();
    for pairing in [
        serde_json::json!({"listen": ["127.0.0.1:0"]}),
        serde_json::json!({"relay": "http://127.0.0.1:9/"}),
    ] {
        std::fs::write(
            paneflow_home::config_path_in(dir.path()),
            serde_json::json!({"server": {"pairing": pairing}}).to_string(),
        )
        .unwrap();
        let refused = service.open(dir.path(), Some("Test"), None).unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotSupported);
        assert!(
            refused.message.contains("--elevated"),
            "{}",
            refused.message
        );
    }
    assert!(service.listeners().is_empty());
}

#[test]
fn reveal_requires_a_commitment_and_the_live_challenge() {
    let (service, dir, _) = setup();
    for case in 0..4 {
        open(&service, &dir);
        let device = Device::generate().unwrap();
        let key = device.0.public_key_raw().try_into().unwrap();
        let (mut stream, token) = {
            let slot = service.listener();
            let listener = slot.as_ref().unwrap();
            let token = listener.front.window().as_ref().unwrap().token;
            (
                transport::connect(
                    &listener.addresses,
                    listener.front.pin,
                    &device.0,
                    true,
                    LIFETIME,
                )
                .unwrap(),
                token,
            )
        };
        let mut challenge = [0; 32];
        if case != 0 {
            send(
                &mut stream,
                Message::Commit {
                    token,
                    key,
                    name: "Test".into(),
                    commitment: commitment(key, [2; 32]),
                },
            )
            .unwrap();
            let reply = receive(&mut stream).unwrap();
            assert!(matches!(reply, Message::Challenge(_)));
            if let Message::Challenge(n) = reply {
                challenge = n
            }
        }
        match case {
            2 => challenge[0] ^= 1,
            3 => {
                open(&service, &dir);
            }
            _ => {}
        }
        send(
            &mut stream,
            Message::Reveal {
                nonce: if case == 1 { [3; 32] } else { [2; 32] },
                challenge,
            },
        )
        .unwrap();
        assert!(matches!(receive(&mut stream), Ok(Message::Refused)));
        assert!(service.status(dir.path()).request.is_none());
    }
}

#[test]
fn an_unpaired_certificate_cannot_open_control_or_commit_a_different_key() {
    let (service, dir, _link) = setup();
    let (addresses, pin, token) = {
        let slot = service.listener();
        let listener = slot.as_ref().unwrap();
        let token = listener.front.window().as_ref().unwrap().token;
        (listener.addresses.clone(), listener.front.pin, token)
    };
    let device = Device::generate().unwrap();
    let entry = Entry {
        home: dir.path().into(),
        credentials: client::Credentials {
            addresses: addresses.clone(),
            pin,
            name: "Test".into(),
            key: device.0.serialize_der(),
            server: None,
            relay: None,
        },
    };
    use paneflow_wire::client::{Control, Opened, hello};
    assert!(
        matches!(Control::open(entry.endpoint().unwrap(),&hello(1,1,None),LIFETIME).unwrap(),Opened::Refused(r) if r.status==403)
    );
    let mut stream = transport::connect(&addresses, pin, &device.0, true, LIFETIME).unwrap();
    let key = [1; 32];
    send(
        &mut stream,
        Message::Commit {
            token,
            key,
            name: "Other".into(),
            commitment: commitment(key, [2; 32]),
        },
    )
    .unwrap();
    assert!(matches!(receive(&mut stream), Ok(Message::Refused)));
    assert!(service.status(dir.path()).request.is_none());
}

#[test]
fn only_a_removed_device_is_told_it_is_not_paired_and_a_closing_server_never_says_so() {
    let (service, home, link) = setup();
    let laptop = tempfile::tempdir().unwrap();
    let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
    let id = pending.request.device_id.clone();
    service.decide(&id, true).unwrap();
    let endpoint = pending.wait(laptop.path()).unwrap().endpoint().unwrap();
    let ask = || paneflow_wire::client::get(&endpoint, "/api/help", LIFETIME).unwrap();
    let closing = ask();
    assert_eq!(closing.status, 403);
    assert!(!closing.refuses_an_unpaired_device(), "{closing:?}");
    service.remove(home.path(), &id).unwrap();
    let removed = ask();
    assert_eq!(removed.status, 403);
    assert!(removed.refuses_an_unpaired_device(), "{removed:?}");
}

#[test]
fn a_tls_send_cut_short_by_its_deadline_breaks_the_link() {
    const PAYLOAD: usize = 64 * 1024 * 1024;
    let wait = Duration::from_secs(20);
    let server_key = Device::generate().unwrap();
    let (pin, config) = tls::server(&server_key.0, None).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(wait)).unwrap();
        let mut conn = rustls::ServerConnection::new(config).unwrap();
        while conn.is_handshaking() {
            conn.complete_io(&mut socket).unwrap();
        }
        released.recv_timeout(wait).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, socket);
        let mut received = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        while let Ok(read) = stream.read(&mut chunk) {
            if read == 0 {
                break;
            }
            received.extend_from_slice(&chunk[..read]);
        }
        received
    });
    let device = Device::generate().unwrap();
    let channel = transport::api(&address, pin, &device.0, wait).unwrap().0;
    let (recv, mut send) = paneflow_wire::Duplex::remote(channel).split();
    let peer = send.peer();
    let cut = send
        .send_all(&vec![7u8; PAYLOAD], Duration::from_millis(200))
        .expect_err("a peer that does not read cannot take 64 MiB in 200 ms");
    assert_eq!(cut.kind(), io::ErrorKind::TimedOut, "{cut}");
    assert!(peer.is_broken(), "a message cut short left the link open");
    release.send(()).unwrap();
    let after = send
        .send_all(b"after the cut", wait)
        .expect_err("a link broken inside a message takes no further message");
    assert_eq!(after.kind(), io::ErrorKind::BrokenPipe, "{after}");
    drop((send, recv, peer));
    let received = server.join().unwrap();
    assert!(received.len() < PAYLOAD, "{} bytes", received.len());
    assert!(
        received.iter().all(|&byte| byte == 7),
        "the peer received bytes after the cut"
    );
}

#[test]
fn a_tls_link_keeps_reading_while_its_own_send_waits_for_the_peer() {
    const PAYLOAD: usize = 16 * 1024 * 1024;
    let wait = Duration::from_secs(20);
    let server_key = Device::generate().unwrap();
    let (pin, config) = tls::server(&server_key.0, None).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(wait)).unwrap();
        socket.set_write_timeout(Some(wait)).unwrap();
        let conn = rustls::ServerConnection::new(config).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, socket);
        stream.write_all(&vec![1u8; PAYLOAD])?;
        stream.flush()?;
        let mut received = vec![0u8; PAYLOAD];
        stream.read_exact(&mut received)?;
        std::io::Result::Ok(received.iter().all(|&byte| byte == 7))
    });
    let device = Device::generate().unwrap();
    let channel = transport::api(&address, pin, &device.0, wait).unwrap().0;
    let (mut recv, mut send) = paneflow_wire::Duplex::remote(channel).split();
    let reader = std::thread::spawn(move || {
        let mut chunk = vec![0u8; 64 * 1024];
        let mut read = 0;
        while read < PAYLOAD {
            match recv.recv(&mut chunk, std::time::Instant::now() + wait) {
                Ok(0) | Err(_) => break,
                Ok(count) => read += count,
            }
        }
        read
    });
    let sent = send.send_all(&vec![7u8; PAYLOAD], wait);
    assert!(
        sent.is_ok(),
        "both sides waited for each other to read: {sent:?}"
    );
    assert_eq!(reader.join().unwrap(), PAYLOAD);
    assert!(server.join().unwrap().unwrap());
}
