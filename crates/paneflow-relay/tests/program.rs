use crate::support::{Authority, Relay, Server, eventually, free_port, patiently};
use futures_util::StreamExt;
use iroh_relay::quic::QuicClient;
use std::net::SocketAddr;

async fn observed(relay: &Relay, trust: rustls::ClientConfig) -> Option<(SocketAddr, SocketAddr)> {
    let endpoint = noq::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let place = SocketAddr::from(([127, 0, 0, 1], relay.discovery));
    let client = QuicClient::new(endpoint.clone(), trust);
    let connection = client.create_conn(place, "127.0.0.1").await.ok()?;
    let mut addresses = connection.observed_external_addr();
    let seen = patiently("the observed address", addresses.next()).await?;
    Some((seen, endpoint.local_addr().unwrap()))
}

#[tokio::test(flavor = "multi_thread")]
async fn https_and_address_discovery_answer_with_the_certificate_of_the_owner() {
    let home = Server::new();
    let mut relay = Relay::start(&[&home]);
    assert!(relay.get("ping").await.unwrap().contains("200"));
    let (seen, own) = observed(&relay, relay.authority.trust()).await.unwrap();
    assert_eq!(seen, own);

    let next = Authority::new();
    assert!(observed(&relay, next.trust()).await.is_none());
    next.issue(relay.folder.path());
    let old = std::mem::replace(&mut relay.authority, next);
    eventually("the renewed certificate is served", async || {
        relay.get("ping").await.is_ok()
    })
    .await;
    assert!(observed(&relay, relay.authority.trust()).await.is_some());
    assert!(observed(&relay, old.trust()).await.is_none());
    assert!(relay.log().contains("the certificate was renewed"));
}

#[test]
fn a_relay_without_a_usable_access_list_does_not_start() {
    let home = Server::new();
    let port = free_port();
    let relay = Relay::prepare(&[], &format!("http://127.0.0.1:{port}/"), "");
    let refuses = |expected: &str| {
        for command in ["serve", "check"] {
            let output = relay.run(&[command]);
            let error = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(2), "{error}");
            assert!(error.contains(expected), "{error}");
        }
    };
    refuses("cannot be used");
    std::fs::write(relay.servers(), "\n").unwrap();
    refuses("is empty");
    std::fs::write(relay.servers(), "everyone\n").unwrap();
    refuses("line 1");
    std::fs::write(relay.servers(), "").unwrap();
    let identity = home.identity().to_string();
    assert!(relay.run(&["allow", &identity, "home"]).status.success());
    assert!(relay.run(&["check"]).status.success());
    let listed = String::from_utf8(relay.run(&["list"]).stdout).unwrap();
    assert_eq!(listed, format!("{identity} home\n"));
}

#[cfg(debug_assertions)]
#[test]
fn a_relay_refuses_a_relative_home_only_when_its_settings_would_come_from_there() {
    if cfg!(unix) && std::path::Path::new("/etc/paneflow-relay/relay.toml").exists() {
        return;
    }
    let user = tempfile::tempdir().unwrap();
    let run = |arguments: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-relay"))
            .args(arguments)
            .current_dir(user.path())
            .env(paneflow_home::TEST_USER_HOME_ENV, user.path())
            .env(paneflow_home::HOME_ENV, "state")
            .env_remove("PANEFLOW_RELAY_CONFIG")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        String::from_utf8(output.stderr).unwrap()
    };
    let refused = run(&["check"]);
    assert!(
        refused.starts_with("error: PANEFLOW_HOME is \"state\", which is not a full path."),
        "{refused}"
    );
    let named = run(&["--config", "named.toml", "check"]);
    assert!(named.contains("named.toml"), "{named}");
    assert!(!named.contains("PANEFLOW_HOME"), "{named}");
}
