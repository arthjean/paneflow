#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_api::methods::hosts::Host;
use paneflow_host::ssh::Questions;
use paneflow_wire::client::{Tunnelled, tunnel};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};

use crate::one_server::{PATIENCE, Server, control, serve, server_executable};

struct App {
    _server: Server,
    home: tempfile::TempDir,
}

pub(crate) fn fixture(home: &Path) -> PathBuf {
    let plugins = home.join("network-plugins");
    fs::create_dir(&plugins).unwrap();
    let name = format!("paneflow-net-fixture{}", std::env::consts::EXE_SUFFIX);
    let plugin = plugins.join(name);
    fs::copy(env!("CARGO_BIN_EXE_paneflow-session-fixture"), &plugin).unwrap();
    plugin
}

impl App {
    fn start(prepare: impl FnOnce(&Path)) -> Self {
        Self::listening(prepare, &[])
    }

    fn listening(prepare: impl FnOnce(&Path), extra: &[&str]) -> Self {
        let mut flags = vec!["--extra-listen", "fixture://127.0.0.1:0"];
        flags.extend_from_slice(extra);
        Self::spawn(prepare, &flags)
    }

    fn spawn(prepare: impl FnOnce(&Path), flags: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell":shell, "shell_integration":false}).to_string(),
        )
        .unwrap();
        prepare(home.path());
        let server = serve(home.path(), &server_executable(), flags);
        drop(control(home.path()));
        Self {
            _server: server,
            home,
        }
    }

    fn call(&self, method: &str, params: Value) -> Value {
        let response = control(self.home.path()).call(method, params).unwrap();
        assert!(response.get("error").is_none(), "{method}: {response}");
        response["payload"].clone()
    }

    fn state(&self, state: &str) -> Value {
        wait_for(|| {
            let result = self.call("server.status", json!({}));
            let plugin = &result["network_plugins"][0];
            (plugin["state"] == state).then(|| plugin.clone())
        })
    }

    fn address(&self) -> String {
        self.state("running")["address"].as_str().unwrap().into()
    }

    fn open(&self, address: &str) -> Result<Link, String> {
        open_from(self.home.path(), address)
    }
}

pub(crate) fn open_from(home: &Path, address: &str) -> Result<Link, String> {
    let host = Host {
        label: "fixture".into(),
        endpoints: vec![address.into()],
        ..Host::default()
    };
    let (link, _, _) =
        paneflow_host::remote::connect(&host, home, &Questions::unattended(), |endpoint| {
            Link::open(
                endpoint,
                LinkHello::new("cli", "network-test", "0"),
                |_, _| {},
            )
            .map_err(|error| error.to_string())
        })?;
    Ok(link)
}

fn wait_for<T>(mut value: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(result) = value() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "Expected network state did not arrive."
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn named_callers_reach_both_servers_and_a_terminal_through_one_plugin_each() {
    let near = App::start(|home| {
        fixture(home);
    });
    let far = App::start(|home| {
        fixture(home);
    });
    let near_address = near.address();
    let far_address = far.address();
    for (from, address) in [(&near, &far_address), (&far, &near_address)] {
        let link = from.open(address).unwrap();
        let identified = link.call("system.whoami", json!({}), PATIENCE).unwrap();
        assert_eq!(identified["principal"], "external");
        assert_eq!(identified["identity"]["kind"], "network_plugin");
        assert_eq!(identified["identity"]["display"], "fixture-device");
        link.close();
    }

    let made = near.call(
        "hosts.put",
        json!({"host":{"label":"lab","endpoints":[far_address]}}),
    );
    near.call(
        "workspace.create",
        json!({"name":"Network terminal", "cwd":near.home.path()}),
    );
    let terminal = near.call(
        "surface.create",
        json!({
            "variant":"terminal.shell", "host":made["host"]["id"], "options":{"cwd":far.home.path()}
        }),
    );
    let session = &terminal["session"];
    near.call(
        "session.input",
        json!({"session":session, "data":"ZWNobyBuZXR3b3JrLWZpeHR1cmUN"}),
    );
    wait_for(|| {
        let content = near.call("terminal.format", json!({"session":session,"unwrap":true}));
        content["content"]
            .as_str()
            .filter(|text| text.lines().any(|line| line == "network-fixture"))
            .map(str::to_owned)
    });
    near.call(
        "surface.close",
        json!({"surface_id":terminal["surface_id"]}),
    );
}

#[test]
fn network_provider_metadata_describes_the_connection_without_granting_permissions() {
    let remote = App::start(|home| {
        fixture(home);
        fs::write(home.join("network-details"), []).unwrap();
    });
    let local = App::spawn(
        |home| {
            fixture(home);
        },
        &[],
    );
    let advertised = remote.state("running");
    let address = advertised["address"].as_str().unwrap();
    let details = &advertised["network_info"];
    assert_eq!(details["dns_name"], "lab.fixture.test");
    assert_eq!(details["network_name"], "Isolated network");
    assert_eq!(details["owner_id"], "fixture-owner");
    assert_eq!(details["owner_login"], "owner@example.test");
    assert_eq!(details["tags"], json!(["test:network"]));
    assert_eq!(details["listening"], true);
    assert_eq!(details["listen_on"], json!([address]));

    let connected = local.open(address).unwrap();
    let who = connected
        .call("system.whoami", json!({}), PATIENCE)
        .unwrap();
    assert_eq!(who["principal"], "external");
    let identity = &who["identity"];
    assert_eq!(identity["device_id"], "network:fixture:fixture-device");
    assert_eq!(identity["display"], "Lab device");
    let peer = &identity["network_peer"];
    assert_eq!(peer["login"], "fixture@example.test");
    assert_eq!(peer["node"], "lab-node");
    assert_eq!(peer["user_id"], "test-account");
    assert_eq!(peer["node_id"], "provider-node-1");
    assert_eq!(peer["tags"], json!(["test:team"]));
    assert_eq!(peer["capabilities"], json!(["owner"]));
    assert_eq!(
        peer["local_address"],
        address.strip_prefix("fixture://").unwrap()
    );
    let arrived: std::net::SocketAddr = peer["address"].as_str().unwrap().parse().unwrap();
    assert!(arrived.ip().is_loopback());
    assert_eq!(identity["remote_addr"], peer["address"]);
    assert!(connected.call("server.stop", json!({}), PATIENCE).is_err());
    let status = connected
        .call("server.status", json!({}), PATIENCE)
        .unwrap();
    let published = &status["network_plugins"][0]["network_info"];
    assert_eq!(published["dns_name"], "lab.fixture.test");
    assert!(published.get("owner_id").is_none());
    assert!(published.get("owner_login").is_none());
    connected.close();
}

#[test]
fn a_provider_can_return_a_sign_in_link_for_a_local_dial() {
    let app = App::spawn(
        |home| {
            fixture(home);
        },
        &[],
    );
    let endpoint = paneflow_home::host_endpoint_path(app.home.path());
    let refused = tunnel(
        endpoint.as_path(),
        "/api/net/dial?address=fixture%3A%2F%2Fsign-in",
        PATIENCE,
    )
    .unwrap();
    let Tunnelled::Refused(refused) = refused else {
        panic!("authentication required a sign-in response");
    };
    assert_eq!(refused.status, 409);
    let body: Value = serde_json::from_slice(&refused.body).unwrap();
    assert_eq!(
        body["error"]["data"]["auth_url"],
        "https://login.example.test/paneflow"
    );
    let refused = tunnel(
        endpoint.as_path(),
        "/api/net/dial?address=fixture%3A%2F%2Finvalid-sign-in",
        PATIENCE,
    )
    .unwrap();
    let Tunnelled::Refused(refused) = refused else {
        panic!("authentication with an unusable sign-in link must still refuse");
    };
    assert_eq!(refused.status, 409);
    let body: Value = serde_json::from_slice(&refused.body).unwrap();
    assert_eq!(body["error"]["message"], "Sign in to this network first.");
    assert!(body["error"].get("data").is_none());
}

#[test]
fn silent_local_connections_never_keep_a_network_from_opening() {
    let far = App::start(|home| {
        fixture(home);
    });
    let near = App::start(|home| {
        fixture(home);
        fs::write(home.join("network-silence"), []).unwrap();
    });
    let link = near.open(&far.address()).unwrap();
    link.close();
}

#[test]
fn missing_programs_and_unnamed_callers_are_refused_and_a_crash_recovers() {
    let missing = App::start(|_| {});
    assert!(
        missing.state("failed")["error"]
            .as_str()
            .unwrap()
            .contains("paneflow-net-fixture")
    );
    let far = App::start(|home| {
        fixture(home);
        fs::write(home.join("network-crash"), []).unwrap();
    });
    assert!(
        far.state("failed")["error"]
            .as_str()
            .unwrap()
            .contains("exited")
    );
    let near = App::start(|home| {
        fixture(home);
        fs::write(home.join("network-unnamed"), []).unwrap();
    });
    assert!(near.open(&far.address()).is_err());
}

#[test]
fn sign_in_links_are_visible_on_the_local_socket_but_not_to_a_network_caller() {
    let app = App::listening(
        |home| {
            fixture(home);
            let name = format!("paneflow-net-fixture-login{}", std::env::consts::EXE_SUFFIX);
            fs::copy(
                env!("CARGO_BIN_EXE_paneflow-session-fixture"),
                home.join("network-plugins").join(name),
            )
            .unwrap();
        },
        &["--extra-listen", "fixture-login://shop"],
    );
    let login = wait_for(|| {
        let status = app.call("server.status", json!({}));
        let login = &status["network_plugins"][1];
        (login["state"] == "needs_login").then(|| login.clone())
    });
    assert_eq!(login["auth_url"], "https://login.example.test/paneflow");
    let dialer = App::spawn(
        |home| {
            fixture(home);
        },
        &[],
    );
    assert!(
        dialer
            .call("server.status", json!({}))
            .get("network_plugins")
            .is_none()
    );
    let link = dialer.open(&app.address()).unwrap();
    assert!(dialer.state("running").get("addresses").is_none());
    let status = link.call("server.status", json!({}), PATIENCE).unwrap();
    let login = &status["network_plugins"][1];
    assert_eq!(login["state"], "needs_login");
    assert!(login.get("auth_url").is_none());
    let tunneled = tunnel(
        link.endpoint().clone(),
        "/api/net/dial?address=fixture-login%3A%2F%2Fshop",
        PATIENCE,
    )
    .unwrap();
    let Tunnelled::Refused(refused) = tunneled else {
        panic!("a remote caller must not dial from the server");
    };
    assert_eq!(refused.status, 403);
    link.close();
    assert!(
        app.open("fixture-login://shop").is_err(),
        "a pending sign-in must prevent dialing"
    );
}

pub(crate) fn packaged_server(with_provider: bool) -> (tempfile::TempDir, PathBuf) {
    let package = tempfile::tempdir().unwrap();
    let executable = package
        .path()
        .join(server_executable().file_name().unwrap());
    fs::copy(server_executable(), &executable).unwrap();
    if with_provider {
        let name = format!("paneflow-net-tailscale{}", std::env::consts::EXE_SUFFIX);
        fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            package.path().join(name),
        )
        .unwrap();
    }
    (package, executable)
}

#[test]
fn the_bundled_node_is_off_until_enabled_and_its_login_is_local() {
    let (_package, executable) = packaged_server(true);
    let home = tempfile::tempdir().unwrap();
    fixture(home.path());
    let server = serve(
        home.path(),
        &executable,
        &["--extra-listen", "fixture://127.0.0.1:0"],
    );
    let app = App {
        _server: server,
        home,
    };
    let status = || app.call("server.status", json!({}))["tailscale"].clone();
    assert_eq!(status()["state"], "disabled");
    let local_address = paneflow_home::host_endpoint_path(app.home.path());
    let (near, local_events) = Link::open_with_channel(
        &local_address,
        LinkHello::new("cli", "tailnet-local-proof", "0"),
    )
    .unwrap();
    let dialer = App::spawn(
        |home| {
            fixture(home);
        },
        &[],
    );
    let remote = dialer.open(&app.address()).unwrap();
    let (afar, remote_events) = Link::open_with_channel(
        remote.endpoint().clone(),
        LinkHello::new("cli", "tailnet-remote-proof", "0"),
    )
    .unwrap();
    for follower in [&near, &afar] {
        follower
            .follow(
                "events.follow",
                json!({"types":["tailscale_status_changed"]}),
            )
            .unwrap();
    }
    let next_status = |events: &std::sync::mpsc::Receiver<LinkEvent>| {
        let expires = Instant::now() + PATIENCE;
        loop {
            if let LinkEvent::Event { payload, .. } = events
                .recv_timeout(expires.saturating_duration_since(Instant::now()))
                .unwrap()
                && payload["type"] == "tailscale_status_changed"
            {
                return payload["data"].clone();
            }
        }
    };
    app.call("server.tailscale.enable", json!({}));
    wait_for(|| {
        let current = status();
        (current["state"] == "needs_login").then_some(current)
    });
    for events in [&local_events, &remote_events] {
        while next_status(events)["state"] != "needs_login" {}
    }
    assert_eq!(
        app.call("server.tailscale.login", json!({}))["tailscale"]["auth_url"],
        "https://login.example.test/paneflow"
    );
    assert_eq!(status()["auth_url"], "https://login.example.test/paneflow");
    assert_eq!(
        next_status(&local_events)["auth_url"],
        "https://login.example.test/paneflow"
    );
    assert!(next_status(&remote_events).get("auth_url").is_none());
    let remote_status = remote.call("server.status", json!({}), PATIENCE).unwrap();
    assert_eq!(remote_status["tailscale"]["state"], "needs_login");
    assert!(remote_status["tailscale"].get("auth_url").is_none());
    assert!(
        remote
            .call("server.tailscale.disable", json!({}), PATIENCE)
            .is_err()
    );
    near.close();
    afar.close();
    remote.close();

    let dial = |port| {
        let path = format!("/api/tailnet/dial?host=lab.trial.ts.net&port={port}&tls=1");
        match tunnel(&local_address, &path, PATIENCE).unwrap() {
            Tunnelled::Refused(reply) => reply.status,
            Tunnelled::Open(_) => panic!("the route should refuse before taking a provider stream"),
        }
    };
    assert_eq!(dial(0), 400);
    assert_eq!(dial(443), 403);
    app.call(
        "hosts.put",
        json!({"host":{"label":"lab","endpoints":["https://lab.trial.ts.net"]}}),
    );
    assert_eq!(dial(443), 409);
    assert_eq!(dial(444), 403);

    assert_eq!(
        app.call("server.tailscale.rename", json!({"hostname":"studio"}))["tailscale"]["dns_name"],
        "studio.trial.ts.net"
    );
    assert_eq!(
        app.call("server.tailscale.enable", json!({"outbound":true}))["tailscale"]["outbound"],
        true
    );
    assert_eq!(
        app.call("server.tailscale.logout", json!({}))["tailscale"]["state"],
        "disabled"
    );
    assert_eq!(status()["state"], "disabled");
    assert_eq!(
        app.call("server.tailscale.disable", json!({}))["tailscale"]["state"],
        "disabled"
    );
}

#[test]
fn tailnet_metadata_reaches_a_subscriber_across_owner_tagged_and_failed_reports() {
    let (_package, executable) = packaged_server(true);
    let home = tempfile::tempdir().unwrap();
    let server = serve(home.path(), &executable, &[]);
    let app = App {
        _server: server,
        home,
    };
    drop(control(app.home.path()));
    let endpoint = paneflow_home::host_endpoint_path(app.home.path());
    let (link, events) = Link::open_with_channel(
        &endpoint,
        LinkHello::new("cli", "status-metadata-fixture", "0"),
    )
    .unwrap();
    link.follow(
        "events.follow",
        json!({"types":["tailscale_status_changed"]}),
    )
    .unwrap();
    let path = app.home.path().join("tailscale-status-fixture.json");
    let owned = json!({
        "state":"running", "dns_name":"desk.trial.ts.net",
        "account":{"login_name":"local-owner@example.test"}, "tailnet_name":"Local trial",
        "allow_tailnet_members":false, "outbound":true,
        "https":{"state":"available","url":"https://desk.trial.ts.net"},
        "control_url":"http://127.0.0.1:19876",
    });
    let tagged = json!({
        "state":"running", "dns_name":"lab.trial.ts.net", "tailnet_name":"Local trial",
        "allow_tailnet_members":true, "tags":["tag:lab"], "outbound":true,
        "https":{"state":"pending"}, "control_url":"http://127.0.0.1:19876",
    });
    for wanted in [owned, tagged] {
        fs::write(&path, wanted.to_string()).unwrap();
        let answered = app.call("server.tailscale.enable", json!({}))["tailscale"].clone();
        assert!(
            answered == wanted || answered["state"] == "starting",
            "{answered}"
        );
        assert_eq!(
            next_tailnet_report(&events, |status| status["state"] == "running"),
            wanted
        );
        assert_eq!(app.call("server.status", json!({}))["tailscale"], wanted);
        app.call("server.tailscale.disable", json!({}));
    }
    fs::write(
        path,
        json!({"state":"disabled","allow_tailnet_members":false,"error":"isolated provider startup failure"}).to_string(),
    )
    .unwrap();
    let response = control(app.home.path())
        .call("server.tailscale.enable", json!({}))
        .unwrap();
    assert!(
        response.get("error").is_some() || response["payload"]["tailscale"]["state"] == "starting",
        "{response}"
    );
    let failed = next_tailnet_report(&events, |status| status.get("error").is_some());
    assert_eq!(
        failed,
        json!({"state":"disabled","allow_tailnet_members":false,"error":"The built-in Tailscale node could not start."})
    );
    assert_eq!(
        app.call("server.status", json!({}))["tailscale"]["error"],
        "isolated provider startup failure"
    );
}

fn next_tailnet_report(
    events: &std::sync::mpsc::Receiver<LinkEvent>,
    matches: impl Fn(&Value) -> bool,
) -> Value {
    let expires = Instant::now() + PATIENCE;
    loop {
        if let LinkEvent::Event { payload, .. } = events
            .recv_timeout(expires.saturating_duration_since(Instant::now()))
            .unwrap()
            && payload["type"] == "tailscale_status_changed"
            && matches(&payload["data"])
        {
            return payload["data"].clone();
        }
    }
}

#[test]
fn a_saved_tailnet_address_reports_an_unsupported_local_provider() {
    let (_package, executable) = packaged_server(false);
    let home = tempfile::tempdir().unwrap();
    let server = serve(home.path(), &executable, &[]);
    let app = App {
        _server: server,
        home,
    };
    app.call(
        "hosts.put",
        json!({"host":{"label":"lab","endpoints":["https://lab.trial.ts.net"]}}),
    );
    let endpoint = paneflow_home::host_endpoint_path(app.home.path());
    let path = "/api/tailnet/dial?host=lab.trial.ts.net&port=443&tls=1";
    let Tunnelled::Refused(reply) = tunnel(&endpoint, path, PATIENCE).unwrap() else {
        panic!("the server has no bundled provider");
    };
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json().unwrap()["error"]["code"], "not_supported");
}

#[test]
fn a_program_writable_by_another_user_is_refused() {
    let app = App::start(|home| {
        let path = fixture(home);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o777)).unwrap();
        }
        #[cfg(windows)]
        {
            let granted = std::process::Command::new("icacls.exe")
                .arg(path)
                .args(["/grant", "*S-1-5-32-545:(M)"])
                .output()
                .unwrap();
            assert!(granted.status.success(), "{granted:?}");
        }
    });
    let failed = app.state("failed");
    let error = failed["error"].as_str().unwrap();
    let executable = format!(
        "paneflow-net-fixture{}: another account",
        std::env::consts::EXE_SUFFIX
    );
    assert!(error.contains(&executable), "{error}");
}
