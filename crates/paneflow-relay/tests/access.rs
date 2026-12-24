use crate::support::{
    Relay, Server, delivers, eventually, hear, hears_nothing, is_cut, patiently, say,
};
use iroh_base::SecretKey;
use paneflow_relay_protocol::{
    PAIRING_LIFETIME, PairingSecret, REFUSED_DEVICE, REFUSED_PAIRING_GUEST, REFUSED_PAIRING_SECRET,
    Refusal,
};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_device_reaches_its_server_until_it_is_removed() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let (phone, laptop, stranger) = keys();
    assert!(relay.device(&home, &phone).await.is_err());

    assert_eq!(home.declare(&relay, &[&phone, &laptop]).await.refused, None);
    let mut server = relay.server(&home).await;
    let mut on_phone = relay.device(&home, &phone).await.unwrap();
    let mut on_laptop = relay.device(&home, &laptop).await.unwrap();
    delivers(&mut on_phone, &home.key, &mut server, b"from the phone").await;
    delivers(&mut server, &phone, &mut on_phone, b"to the phone").await;

    let refused = relay.device(&home, &stranger).await.unwrap_err();
    assert!(refused.contains(REFUSED_DEVICE), "{refused}");

    assert_eq!(home.declare(&relay, &[&laptop]).await.refused, None);
    assert!(is_cut(&mut on_phone).await);
    let refused = relay.device(&home, &phone).await.unwrap_err();
    assert!(refused.contains(REFUSED_DEVICE), "{refused}");
    delivers(&mut on_laptop, &home.key, &mut server, b"still here").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_access_serves_one_guest_at_a_time_for_pairing_only() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let (guest, other, _) = keys();
    let (secret, wrong) = (secret(), secret());
    let pairing = Some((&secret, PAIRING_LIFETIME));
    home.declare_pairing(&relay, &[], pairing).await;
    let space = relay
        .address
        .pairing_space(&home.identity(), &secret.access());
    let token = secret.token();

    for wrong in [None, Some(wrong.token()), Some("x".into())] {
        let refused = relay.link(&space, &guest, wrong.as_deref()).await;
        let refused = refused.unwrap_err();
        assert!(refused.contains(REFUSED_PAIRING_SECRET), "{refused}");
    }
    let mut server = relay.link(&space, &home.key, Some(&token)).await.unwrap();
    let mut on_guest = relay.link(&space, &guest, Some(&token)).await.unwrap();
    delivers(&mut on_guest, &home.key, &mut server, b"pair me").await;

    let refused = relay.link(&space, &other, Some(&token)).await.unwrap_err();
    assert!(refused.contains(REFUSED_PAIRING_GUEST), "{refused}");
    drop(on_guest);
    let mut on_guest = loop {
        match relay.link(&space, &other, Some(&token)).await {
            Ok(link) => break link,
            Err(refused) => assert!(refused.contains(REFUSED_PAIRING_GUEST), "{refused}"),
        }
    };
    delivers(&mut on_guest, &home.key, &mut server, b"pair me instead").await;
    let refused = relay.link(&space, &guest, Some(&token)).await.unwrap_err();
    assert!(refused.contains(REFUSED_PAIRING_GUEST), "{refused}");
    let own = relay.address.server_space(&home.identity());
    let refused = relay.link(&own, &guest, Some(&token)).await.unwrap_err();
    assert!(refused.contains(REFUSED_DEVICE), "{refused}");

    let next = PairingSecret::generate().unwrap();
    home.declare_pairing(&relay, &[], Some((&next, PAIRING_LIFETIME)))
        .await;
    assert!(is_cut(&mut on_guest).await);
    let refused = relay.link(&space, &guest, Some(&token)).await.unwrap_err();
    assert!(refused.contains("410"), "{refused}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_access_ends_even_if_its_server_asks_for_more() {
    let home = Server::new();
    let relay = Relay::start(&[&home]);
    let (guest, ..) = keys();
    let secret = secret();
    home.declare_pairing(&relay, &[], Some((&secret, Duration::from_secs(3))))
        .await;
    let space = relay
        .address
        .pairing_space(&home.identity(), &secret.access());
    let token = secret.token();
    let mut on_guest = relay.link(&space, &guest, Some(&token)).await.unwrap();
    home.declare_pairing(&relay, &[], Some((&secret, PAIRING_LIFETIME)))
        .await;
    assert!(is_cut(&mut on_guest).await);
    assert!(relay.link(&space, &guest, Some(&token)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_of_two_servers_cannot_reach_each_other() {
    let (home, office) = (Server::new(), Server::new());
    let relay = Relay::start(&[&home, &office]);
    let (at_home, at_home_too, at_office) = keys();
    home.declare(&relay, &[&at_home, &at_home_too]).await;
    office.declare(&relay, &[&at_office]).await;
    let mut home_server = relay.server(&home).await;
    let mut office_server = relay.server(&office).await;
    let mut one = relay.device(&home, &at_home).await.unwrap();
    let mut two = relay.device(&home, &at_home_too).await.unwrap();
    let mut three = relay.device(&office, &at_office).await.unwrap();
    assert!(relay.device(&office, &at_home).await.is_err());

    for target in [&at_office, &office.key, &at_home_too] {
        say(&mut one, target, b"let me in").await;
        say(&mut one, &home.key, b"control").await;
        let heard = patiently("the control", hear(&mut home_server)).await;
        let (from, heard) = heard.unwrap();
        assert_eq!((from, &heard[..]), (at_home.public(), &b"control"[..]));
    }
    say(&mut home_server, &at_office, b"let me in").await;
    hears_nothing(&mut three).await;
    hears_nothing(&mut office_server).await;
    hears_nothing(&mut two).await;
    delivers(&mut office_server, &at_office, &mut three, b"control").await;
    delivers(&mut home_server, &at_home_too, &mut two, b"control").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_access_list_applies_to_a_running_relay() {
    let (home, office) = (Server::new(), Server::new());
    let relay = Relay::start(&[&home]);
    let (phone, ..) = keys();
    let refused = office.declare(&relay, &[&phone]).await.refused;
    assert_eq!(refused, Some(Refusal::ServerNotAllowed));

    let identity = office.identity().to_string();
    assert!(relay.run(&["allow", &identity, "office"]).status.success());
    eventually("the new server is allowed", async || {
        office.declare(&relay, &[&phone]).await.refused.is_none()
    })
    .await;
    let mut on_phone = relay.device(&office, &phone).await.unwrap();

    std::fs::write(relay.servers(), "not a list").unwrap();
    eventually("the mistake is reported", async || {
        relay.log().contains("the access list is unusable")
    })
    .await;
    assert_eq!(office.declare(&relay, &[&phone]).await.refused, None);

    let list = format!("{} server-0\n{identity} office\n", home.identity());
    std::fs::write(relay.servers(), list).unwrap();
    assert!(relay.run(&["revoke", "office"]).status.success());
    assert!(is_cut(&mut on_phone).await);
    let refused = office.declare(&relay, &[&phone]).await.refused;
    assert_eq!(refused, Some(Refusal::ServerNotAllowed));
    assert_eq!(home.declare(&relay, &[]).await.refused, None);
}

fn keys() -> (SecretKey, SecretKey, SecretKey) {
    (
        SecretKey::generate(),
        SecretKey::generate(),
        SecretKey::generate(),
    )
}

fn secret() -> PairingSecret {
    PairingSecret::generate().unwrap()
}
