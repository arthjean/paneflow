use crate::support::{Relay, Server, delivers, hear, is_cut, patiently, say};
use futures_util::{SinkExt, StreamExt};
use iroh_base::SecretKey;
use iroh_relay::protos::relay::{ClientToRelayMsg, RelayToClientMsg};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const SLOW: &str = "bytes_per_second = 65536";

#[tokio::test(flavor = "multi_thread")]
async fn coming_back_closes_the_first_connection_and_buys_no_speed() {
    let home = Server::new();
    let relay = Relay::start_with(&[&home], SLOW);
    let phone = SecretKey::generate();
    home.declare(&relay, &[&phone]).await;
    let mut server = relay.server(&home).await;
    let mut current = relay.device(&home, &phone).await.unwrap();
    let content = vec![7; 15 * 1024];
    let started = Instant::now();
    for _ in 0..12 {
        let mut next = relay.device(&home, &phone).await.unwrap();
        assert!(is_cut(&mut current).await);
        delivers(&mut next, &home.key, &mut server, &content).await;
        current = next;
    }
    let least = Duration::from_secs_f64(11.0 * content.len() as f64 / 65536.0 - 0.25);
    assert!(started.elapsed() >= least, "{:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_flooding_one_device_leaves_the_other_one_answering() {
    let home = Server::new();
    let relay = Relay::start_with(&[&home], SLOW);
    let (flooded, calm) = (SecretKey::generate(), SecretKey::generate());
    home.declare(&relay, &[&flooded, &calm]).await;
    let server = relay.server(&home).await;
    let on_flooded = relay.device(&home, &flooded).await.unwrap();
    let started = Instant::now();
    let mut on_calm = relay.device(&home, &calm).await.unwrap();

    let (mut at_server, from_server) = server.split();
    let from_server = Arc::new(Mutex::new(from_server));
    let (to_flood, to_answer, calm_key) = (flooded.clone(), from_server.clone(), calm.clone());
    let answering = tokio::spawn(async move {
        while let Some(Ok(message)) = at_server.next().await {
            if let RelayToClientMsg::Datagrams {
                remote_endpoint_id,
                datagrams,
            } = message
                && remote_endpoint_id == calm_key.public()
            {
                let mut link = to_answer.lock().await;
                say(&mut *link, &calm_key, &datagrams.contents).await;
            }
        }
    });
    let flooding = tokio::spawn(async move {
        loop {
            let mut link = from_server.lock().await;
            say(&mut *link, &to_flood, &[1; 16 * 1024]).await;
        }
    });
    let (mut at_flooded, mut from_flooded) = on_flooded.split();
    let flooding_back = tokio::spawn({
        let server = home.key.clone();
        async move {
            loop {
                let datagram = ClientToRelayMsg::Datagrams {
                    dst_endpoint_id: server.public(),
                    datagrams: [2; 8 * 1024].into(),
                };
                if from_flooded.send(datagram).await.is_err() {
                    return;
                }
            }
        }
    });
    let drowning = tokio::spawn(async move {
        let mut heard = 0;
        while let Some(Ok(message)) = at_flooded.next().await {
            if let RelayToClientMsg::Datagrams { datagrams, .. } = message {
                heard += datagrams.contents.len();
            }
        }
        heard
    });

    for turn in 0..60_u32 {
        let content = [turn.to_le_bytes(); 64].concat();
        say(&mut on_calm, &home.key, &content).await;
        let (_, heard) = patiently("an answer during the flood", hear(&mut on_calm))
            .await
            .unwrap();
        assert_eq!(heard, content);
    }
    assert!(!answering.is_finished() && !flooding.is_finished());
    assert!(!flooding_back.is_finished() && !drowning.is_finished());
    home.declare(&relay, &[&calm]).await;
    let heard = patiently("the flooded device is cut", drowning).await;
    let heard = heard.unwrap();
    let most = 65536.0 * (started.elapsed().as_secs_f64() + 0.25) + 16384.0;
    assert!(heard > 0 && heard as f64 <= most, "{heard} bytes of {most}");
    flooding.abort();
    answering.abort();
}
