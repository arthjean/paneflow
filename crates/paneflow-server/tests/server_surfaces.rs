#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_wire::Endpoint;
use paneflow_wire::client::{Control, Opened, call_once, hello};
use serde_json::{Value, json};

use crate::one_server::{
    PATIENCE, Server, control, host_identity, serve, server_executable, stop_server,
};

fn started(home: &Path, flags: &[&str]) -> Server {
    serve(home, &server_executable(), flags)
}

fn asked(client: &mut Control, method: &str, payload: Value) -> Value {
    let answer = client.call(method, payload).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

fn opened(endpoint: impl Into<Endpoint>, hello: &Value) -> Box<Control> {
    match Control::open(endpoint, hello, PATIENCE).unwrap() {
        Opened::Welcome(control) => control,
        _ => panic!("the server did not welcome the client"),
    }
}

fn current() -> Value {
    hello(API_REVISION, API_MIN_REVISION, None)
}

fn network(address: &str) -> Endpoint {
    Endpoint::websocket(address, address.parse().unwrap()).unwrap()
}

fn shell(home: &Path) -> Value {
    json!({
        "cwd": home,
        "shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" },
    })
}

fn await_exit(mut server: Server) -> bool {
    let mut child = server.child.take().unwrap();
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    server.child = Some(child);
    false
}

fn await_call(home: &Path, mut done: impl FnMut(&mut Control) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    let mut client = control(home);
    while !done(&mut client) {
        assert!(Instant::now() < deadline, "the server never got there");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_stop_if_idle_is_refused_by_a_program_or_another_client_and_answers_before_it_ends() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &[]);
    let mut caller = control(home.path());
    let other = control(home.path());
    let refused = |caller: &mut Control, named: &str| {
        let answer = caller
            .call("server.stop", json!({"if_idle": true}))
            .unwrap();
        assert_eq!(answer["error"]["code"], "conflict", "{answer}");
        assert_eq!(answer["error"]["message"], named, "{answer}");
    };
    refused(
        &mut caller,
        "the server has 1 other client connection, so it was not stopped",
    );
    let created = asked(&mut caller, "session.create", shell(home.path()));
    let session = created["session"].clone();
    refused(
        &mut caller,
        "the server has 1 running program and 1 other client connection, so it was not stopped",
    );
    drop(other);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let answer = caller
            .call("server.stop", json!({"if_idle": true}))
            .unwrap();
        assert_eq!(answer["error"]["code"], "conflict", "{answer}");
        if answer["error"]["message"] == "the server has 1 running program, so it was not stopped" {
            break;
        }
        assert!(Instant::now() < deadline, "{answer}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = asked(&mut caller, "server.status", json!({}));
    assert_eq!(status["session_count"], 1, "{status}");
    asked(&mut caller, "session.stop", json!({"session": session}));
    assert_eq!(
        asked(&mut caller, "server.stop", json!({"if_idle": true})),
        json!({})
    );
    drop(caller);
    assert!(await_exit(server));
}

#[test]
fn a_stop_ends_the_programs_and_the_server_even_when_its_caller_stays_connected() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &[]);
    let mut caller = control(home.path());
    asked(&mut caller, "session.create", shell(home.path()));
    assert_eq!(asked(&mut caller, "server.stop", json!({})), json!({}));
    assert!(await_exit(server));
}

#[test]
fn a_program_that_starts_while_an_idle_stop_is_asked_is_never_ended_by_it() {
    for delay in [0, 1, 3, 6, 12, 25] {
        let home = tempfile::tempdir().unwrap();
        let server = started(home.path(), &[]);
        let mut stopping = control(home.path());
        let (go, ready) = std::sync::mpsc::channel::<()>();
        let folder = home.path().to_path_buf();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let creating = std::thread::spawn(move || {
            ready.recv().unwrap();
            call_once(
                endpoint.as_path(),
                &json!({
                    "api_revision": API_REVISION,
                    "method": "session.create",
                    "payload": shell(&folder),
                }),
                PATIENCE,
            )
            .ok()
            .filter(|answer| answer.status == 200)
            .is_some()
        });
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(delay));
        let stopped = stopping
            .call("server.stop", json!({"if_idle": true}))
            .unwrap()
            .get("error")
            .is_none();
        drop(stopping);
        let created = creating.join().unwrap();
        assert!(!(stopped && created), "after {delay} ms");
        if stopped {
            assert!(await_exit(server));
        } else {
            await_call(home.path(), |client| {
                asked(client, "server.status", json!({}))["session_count"] == 1
            });
            stop_server(server);
        }
    }
}

#[test]
fn an_exit_empty_server_ends_by_itself_and_never_under_a_program_or_a_client() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &["--exit-empty"]);
    let mut client = control(home.path());
    assert_eq!(
        asked(&mut client, "server.status", json!({}))["exit_empty"],
        true
    );
    std::thread::sleep(Duration::from_secs(7));
    let session = asked(&mut client, "session.create", shell(home.path()))["session"].clone();
    drop(client);
    std::thread::sleep(Duration::from_secs(7));
    let mut client = control(home.path());
    let status = asked(&mut client, "server.status", json!({}));
    assert_eq!(status["session_count"], 1, "{status}");
    asked(&mut client, "session.stop", json!({"session": session}));
    drop(client);
    assert!(await_exit(server));

    let server = started(home.path(), &["--exit-empty"]);
    assert!(await_exit(server), "nobody ever used this server");
}

#[test]
fn a_loopback_address_takes_a_free_port_shown_in_the_status_and_gives_no_control_of_the_server() {
    let home = tempfile::tempdir().unwrap();
    let server = started(
        home.path(),
        &[
            "--allow-anonymous",
            "--extra-listen",
            "tcp://127.0.0.1:0",
            "--extra-listen",
            "tcp://127.0.0.1:0",
            "--allow-origin",
            "https://*.example.com",
        ],
    );
    let mut local = control(home.path());
    let status = asked(&mut local, "server.status", json!({}));
    let listeners = status["listeners"].as_array().unwrap();
    assert_eq!(listeners.len(), 3, "{status}");
    let endpoint = status["endpoint"].clone();
    assert_eq!(
        listeners[0],
        json!({
            "endpoint": endpoint,
            "addresses": [endpoint],
            "transport": if cfg!(windows) { "named_pipe" } else { "unix" },
            "admission": "peer_credentials",
            "primary": true,
        })
    );
    let addresses: Vec<&str> = listeners[1..]
        .iter()
        .map(|listener| {
            assert_eq!(listener["endpoint"], "tcp://127.0.0.1:0");
            assert_eq!(listener["transport"], "tcp");
            assert_eq!(listener["admission"], "anonymous");
            assert_eq!(listener["primary"], false);
            listener["addresses"][0].as_str().unwrap()
        })
        .collect();
    assert_ne!(addresses[0], addresses[1]);
    for address in &addresses {
        assert!(!address.ends_with(":0"), "{address}");
        let mut remote = opened(network(address), &current());
        let who = asked(&mut remote, "system.whoami", json!({}));
        let identity = &who["identity"];
        assert_eq!(identity["kind"], "process", "{who}");
        assert_eq!(identity["transport"], "tcp", "{who}");
        assert_eq!(identity["pid"], std::process::id(), "{who}");
        assert!(
            identity["remote_addr"]
                .as_str()
                .unwrap()
                .starts_with("127.0.0.1:"),
            "{who}"
        );
        assert_eq!(identity["path"], json!(["tcp", "process"]), "{who}");
        for (method, payload) in [
            ("server.stop", json!({})),
            ("server.stop", json!({"if_idle": true})),
            ("host.shutdown", json!({"force": true})),
            ("config.reload", json!({})),
        ] {
            let answer = remote.call(method, payload).unwrap();
            assert_eq!(answer["error"]["code"], "refused", "{method}: {answer}");
        }
    }
    let page = |origin: &str| {
        paneflow_wire::client::exchange(
            network(addresses[0]),
            format!(
                "GET /api/help HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\nConnection: close\r\n\r\n",
                addresses[0]
            )
            .as_bytes(),
            PATIENCE,
        )
        .unwrap()
        .unwrap()
        .status
    };
    assert_eq!(page("https://app.example.com"), 200);
    assert_eq!(page("https://example.org"), 403);
    drop(local);
    stop_server(server);
}

#[test]
fn a_local_caller_and_the_server_are_named_by_their_accounts() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &[]);
    let mut client = control(home.path());
    let who = asked(&mut client, "system.whoami", json!({}));
    let identity = &who["identity"];
    let account = who["account"].as_str().unwrap();
    assert!(!account.is_empty(), "{who}");
    assert_eq!(identity["display"], account, "{who}");
    assert_eq!(identity["kind"], "process", "{who}");
    assert_eq!(identity["pid"], std::process::id(), "{who}");
    let transport = if cfg!(windows) { "named_pipe" } else { "unix" };
    assert_eq!(identity["transport"], transport, "{who}");
    assert_eq!(identity["path"], json!([transport, "process"]), "{who}");
    for (field, known) in [
        ("sid", cfg!(windows)),
        ("uid", cfg!(unix)),
        ("gid", cfg!(unix)),
    ] {
        assert_eq!(identity.get(field).is_some(), known, "{field}: {who}");
    }
    #[cfg(windows)]
    assert!(identity["sid"].as_str().unwrap().starts_with("S-1-"));
    #[cfg(unix)]
    assert_eq!(
        (identity["uid"].as_u64(), identity["gid"].as_u64()),
        unsafe {
            (
                Some(u64::from(libc::geteuid())),
                Some(u64::from(libc::getegid())),
            )
        }
    );
    for absent in [
        "remote_addr",
        "user_id",
        "login_name",
        "node",
        "tags",
        "device_id",
    ] {
        assert!(identity.get(absent).is_none(), "{absent}: {who}");
    }
    drop(client);
    stop_server(server);
}

#[test]
fn every_client_is_listed_with_its_identity_and_an_older_client_keeps_the_old_list() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &[]);
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    host_identity(home.path());
    let mut window = current();
    window["client"] = json!({
        "kind": "app",
        "platform": "test-os",
        "name": "window",
        "version": "1.2.3",
        "actions": ["counters"],
    });
    let window = opened(endpoint.as_path(), &window);
    let mut idle = current();
    idle["client"] = json!({
        "kind": "cli",
        "platform": "other-os",
        "name": "idle",
        "version": "4.5.6",
    });
    let mut idle = opened(endpoint.as_path(), &idle);
    let deadline = Instant::now() + PATIENCE;
    let listed = loop {
        let mut listed = asked(&mut idle, "client.list", json!({}));
        if let Some(clients) = listed["clients"].as_array_mut() {
            clients.retain(|client| client["connection_state"] == "connected");
        }
        if listed["clients"].as_array().unwrap().len() == 2 {
            break listed;
        }
        assert!(
            Instant::now() < deadline,
            "the first client stays: {listed}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let clients = listed["clients"].as_array().unwrap();
    let ids: Vec<&Value> = clients.iter().map(|client| &client["client_id"]).collect();
    assert_eq!(ids, [window.client_id(), idle.client_id()], "{listed}");
    for (client, platform, version) in [
        (&clients[0], "test-os", "1.2.3"),
        (&clients[1], "other-os", "4.5.6"),
    ] {
        assert_eq!(client["info"]["platform"], platform, "{listed}");
        assert_eq!(client["info"]["version"], version, "{listed}");
        assert_eq!(client["identity"]["kind"], "process", "{listed}");
        assert_eq!(client["identity"]["pid"], std::process::id(), "{listed}");
    }
    assert!(clients[1]["info"].get("actions").is_none(), "{listed}");
    let mut old = opened(endpoint.as_path(), &hello(2, 1, None));
    let listed = asked(&mut old, "client.list", json!({}));
    let clients = listed["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 1, "{listed}");
    assert_eq!(clients[0]["client_id"], window.client_id(), "{listed}");
    assert!(clients[0].get("identity").is_none(), "{listed}");
    let who = asked(&mut old, "system.whoami", json!({}));
    assert!(who.get("identity").is_none() && who.get("account").is_none());
    drop((window, idle, old));
    stop_server(server);
}

#[test]
fn a_paired_device_is_named_and_cannot_stop_the_server_or_read_who_else_is_connected() {
    use paneflow_host::pairing::Device;
    let home = tempfile::tempdir().unwrap();
    let laptop = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
    )
    .unwrap();
    let server = started(home.path(), &[]);
    let mut local = control(home.path());
    let link = asked(&mut local, "server.pairing.open", json!({"name": "Studio"}))["link"]
        .as_str()
        .unwrap()
        .to_owned();
    let pending = Device::generate().unwrap().begin(&link, "Laptop").unwrap();
    let id = pending.request.device_id.clone();
    asked(
        &mut local,
        "server.pairing.confirm",
        json!({"device_id": id}),
    );
    let endpoint = pending.wait(laptop.path()).unwrap().endpoint().unwrap();
    let mut remote = opened(endpoint, &current());
    let who = asked(&mut remote, "system.whoami", json!({}));
    let identity = &who["identity"];
    assert_eq!(identity["kind"], "paired_device", "{who}");
    assert_eq!(identity["transport"], "pairing", "{who}");
    assert_eq!(identity["display"], "Laptop", "{who}");
    assert_eq!(identity["device_id"], id, "{who}");
    assert_eq!(identity["path"], json!(["tcp", "tls", "device_key"]));
    assert!(
        identity["remote_addr"]
            .as_str()
            .unwrap()
            .starts_with("127.0.0.1:")
    );
    for absent in ["pid", "uid", "gid", "sid", "user_id", "login_name", "node"] {
        assert!(identity.get(absent).is_none(), "{absent}: {who}");
    }
    for (method, payload) in [
        ("server.stop", json!({})),
        ("host.shutdown", json!({"force": true})),
        ("config.reload", json!({})),
    ] {
        let answer = remote.call(method, payload).unwrap();
        assert_eq!(answer["error"]["code"], "refused", "{method}: {answer}");
    }
    let listed = asked(&mut remote, "client.list", json!({}));
    let clients = listed["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 2, "{listed}");
    assert_eq!(clients[1]["identity"], *identity, "{listed}");
    let transport = if cfg!(windows) { "named_pipe" } else { "unix" };
    assert_eq!(
        clients[0]["identity"],
        json!({"kind": "process", "transport": transport}),
        "{listed}"
    );
    assert!(clients[0].get("pid").is_none(), "{listed}");
    let seen = asked(&mut local, "client.list", json!({}));
    assert_eq!(seen["clients"][1]["identity"], *identity, "{seen}");
    let status = asked(&mut local, "server.status", json!({}));
    let listener = &status["listeners"][1];
    assert_eq!(listener["admission"], "paired_device", "{status}");
    assert_eq!(listener["transport"], "pairing", "{status}");
    assert_eq!(listener["endpoint"], "127.0.0.1:0", "{status}");
    assert!(!listener["addresses"][0].as_str().unwrap().ends_with(":0"));
    drop((local, remote));
    stop_server(server);
}

#[test]
fn the_status_names_the_instance_and_every_load_of_the_chosen_configuration() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("mine.lua");
    std::fs::write(
        &config,
        "paneflow.action{ name = 'first', title = 'First', run = function() end }\npaneflow.bind('ctrl-alt-1', 'first')\n",
    )
    .unwrap();
    let server = started(home.path(), &["--config", config.to_str().unwrap()]);
    let mut client = control(home.path());
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        let status = asked(&mut client, "server.status", json!({}));
        if status["config"]["generation"] == 1 {
            break status;
        }
        assert!(Instant::now() < deadline, "{status}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let record = host_identity(home.path());
    assert_eq!(status["instance_id"], record.host_instance.as_str());
    assert_eq!(
        status["started_at"],
        paneflow_api::time::rfc3339(record.started_at_ms / 1000)
    );
    assert_eq!(status["exit_empty"], false);
    assert_eq!(status["session_count"], 0);
    let first = status["config"]["hash"].as_str().unwrap().to_owned();
    assert_eq!(first.len(), 64, "{status}");
    let loaded = asked(&mut client, "config.status", json!({}));
    assert_eq!(loaded["path"], config.to_str().unwrap(), "{loaded}");
    assert_eq!(loaded["actions"], 1, "{loaded}");
    let same = asked(&mut client, "config.reload", json!({}));
    assert_eq!(
        (&same["generation"], &same["hash"]),
        (&json!(2), &json!(first))
    );
    std::fs::write(&config, "paneflow.action{").unwrap();
    let broken = asked(&mut client, "config.reload", json!({}));
    assert!(broken["generation"].as_u64().unwrap() >= 3, "{broken}");
    assert_eq!(broken["hash"], first, "the active keymap stays: {broken}");
    assert_eq!(broken["problems"][0]["severity"], "error", "{broken}");
    assert_eq!(broken["problems"][0]["file"], "mine.lua", "{broken}");
    std::fs::remove_file(&config).unwrap();
    let gone = asked(&mut client, "config.reload", json!({}));
    assert_eq!(gone["hash"], "", "{gone}");
    drop(client);
    stop_server(server);
}

#[test]
fn the_running_server_reports_its_version_and_build() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &[]);
    let version = asked(&mut control(home.path()), "server.version", json!({}));
    assert_eq!(version["version"], env!("CARGO_PKG_VERSION"), "{version}");
    assert_eq!(
        version["platform"],
        format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
    );
    assert_eq!(version["api_revision"], API_REVISION);
    assert_eq!(version["api_min_revision"], API_MIN_REVISION);
    let built_at = version["built_at"].as_str().unwrap();
    assert_eq!(built_at.len(), "2026-12-24T09:30:00Z".len(), "{version}");
    assert!(built_at <= paneflow_api::time::now().as_str(), "{version}");
    if let Some(commit) = version.get("commit") {
        let commit = commit.as_str().unwrap();
        assert!(
            commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{version}"
        );
    }
    assert_eq!(
        version.get("dirty").is_some(),
        !cfg!(debug_assertions) && version.get("commit").is_some(),
        "an incremental build cannot tell: {version}"
    );
    stop_server(server);
}

#[test]
fn a_server_without_the_saved_sessions_shows_none_and_changes_none() {
    let home = tempfile::tempdir().unwrap();
    let server = started(home.path(), &[]);
    let mut client = control(home.path());
    asked(&mut client, "session.create", shell(home.path()));
    asked(&mut client, "workspace.create", json!({"name": "saved"}));
    drop(client);
    stop_server(server);
    let files = || {
        let mut found = Vec::new();
        let mut folders = vec![home.path().join("host").join("sessions")];
        folders.push(home.path().join("host").join("session-data"));
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    found.push((entry.path(), std::fs::read(entry.path()).unwrap()));
                }
            }
        }
        let database = home.path().join("state.db");
        found.push((database.clone(), std::fs::read(database).unwrap()));
        found.sort();
        found
    };
    let saved = files();
    assert!(!saved.is_empty());
    let server = started(home.path(), &["--restore=false"]);
    let mut client = control(home.path());
    let listed = asked(&mut client, "session.list", json!({}));
    assert_eq!(listed["sessions"], json!([]), "{listed}");
    let listed = asked(&mut client, "workspace.list", json!({}));
    assert_eq!(listed["workspaces"], json!([]), "{listed}");
    asked(&mut client, "session.create", shell(home.path()));
    asked(&mut client, "workspace.create", json!({"name": "unsaved"}));
    drop(client);
    stop_server(server);
    assert_eq!(files(), saved);
    let left: Vec<_> = std::fs::read_dir(home.path().join("host"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("unsaved-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

fn logging(home: &Path, log: &Path, flags: &[&str]) -> Server {
    let _ = std::fs::remove_file(log);
    let file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    logging_to(home, file, flags)
}

fn logging_to(home: &Path, log: std::fs::File, flags: &[&str]) -> Server {
    let child = Command::new(server_executable())
        .arg("--home")
        .arg(home)
        .arg("serve")
        .args(flags)
        .env_remove("RUST_LOG")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap();
    host_identity(home);
    Server {
        home: home.to_path_buf(),
        child: Some(child),
    }
}

#[test]
fn the_most_detailed_log_holds_no_typed_key_and_no_terminal_text() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("server.log");
    let shown = home.path().join("shown");
    std::fs::write(
        &shown,
        b"\x1b]9871;hidden-sequence\x07\x1b_hidden-command\x1b\\shown-text\r\n",
    )
    .unwrap();
    let server = logging(home.path(), &log, &["--log-level", "trace"]);
    let mut client = control(home.path());
    let session = asked(&mut client, "session.create", shell(home.path()))["session"].clone();
    let show = if cfg!(windows) { "type" } else { "cat" };
    for typed in [format!("{show} shown\r"), "typed-secret".to_string()] {
        let data = paneflow_host::protocol::encode_data(typed.as_bytes());
        asked(
            &mut client,
            "session.input",
            json!({"session": session, "data": data}),
        );
    }
    await_call(home.path(), |client| {
        let read = asked(
            client,
            "session.text",
            json!({"session": session, "from": 0}),
        );
        let text = read["text"].as_str().unwrap();
        text.contains("shown-text") && text.contains("typed-secret")
    });
    drop(client);
    stop_server(server);
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("DEBUG"), "{logged}");
    for private in ["hidden-", "shown-text", "typed-secret"] {
        assert!(!logged.contains(private), "{private}: {logged}");
    }
}

#[test]
fn the_log_follows_its_level_its_format_and_its_size() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("server.log");
    let run = |flags: &[&str]| {
        stop_server(logging(home.path(), &log, flags));
        std::fs::read_to_string(&log).unwrap()
    };
    let structured = run(&["--log-format", "json", "--log-level", "debug"]);
    let records: Vec<Value> = structured
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
        .collect();
    assert!(records.iter().any(|record| record["level"] == "info"));
    assert!(records.iter().all(|record| {
        record["time"].is_string() && record["target"].is_string() && record["message"].is_string()
    }));
    let plain = run(&["--log-level", "info"]);
    assert!(plain.contains("INFO"), "{plain}");
    assert_eq!(run(&["--log-level", "error"]), "");
    let short = run(&["--log-level", "info", "--log-max-size", "300B"]);
    assert!(!short.is_empty() && short.len() <= 300, "{short}");
    assert!(plain.len() > 300, "{plain}");
}

#[test]
fn a_limited_log_behind_an_ordinary_redirection_keeps_whole_lines() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("redirected.log");
    let server = logging_to(
        home.path(),
        std::fs::File::create(&log).unwrap(),
        &["--log-max-size", "2KiB", "--log-level", "debug"],
    );
    let mut written = 0;
    for _ in 0..60 {
        asked(&mut control(home.path()), "server.status", json!({}));
        written = written.max(std::fs::metadata(&log).unwrap().len());
    }
    assert!(
        written > 1024,
        "the log never came near its limit: {written}"
    );
    stop_server(server);
    let kept = std::fs::read(&log).unwrap();
    assert!(!kept.contains(&0), "{} bytes with NUL", kept.len());
    assert!((1..=2048).contains(&kept.len()), "{} bytes", kept.len());
    for line in String::from_utf8(kept).unwrap().lines() {
        assert!(line.starts_with('['), "a cut line: {line}");
    }
}

#[test]
fn an_option_that_cannot_hold_stops_the_start_with_its_reason() {
    let home = tempfile::tempdir().unwrap();
    let refused = |flags: &[&str]| {
        let output = Command::new(server_executable())
            .arg("--home")
            .arg(home.path())
            .arg("serve")
            .args(flags)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{flags:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    for (flags, reason) in [
        (
            &["--extra-listen", "tcp://127.0.0.1:0"][..],
            "--allow-anonymous",
        ),
        (
            &["--allow-anonymous", "--extra-listen", "tcp://0.0.0.0:0"],
            "only loopback addresses",
        ),
        (&["--allow-origin", "https://*"], "any website"),
        (&["--config", "missing.lua"], "no file at missing.lua"),
        (&["--socket-mode", "0666"], "only the owner and group bits"),
        (&["--log-max-size", "big"], "50MiB"),
    ] {
        let said = refused(flags);
        assert!(said.contains(reason), "{flags:?}: {said}");
    }
    #[cfg(windows)]
    {
        if crate::server_rights::ordinary() {
            assert!(
                refused(&["--elevated"])
                    .contains("--elevated needs a terminal opened with Run as administrator")
            );
        } else {
            assert!(
                refused(&["--reduced-rights"])
                    .contains("refusing to serve: the server must run with reduced rights")
            );
            let network = [
                "--elevated",
                "--allow-anonymous",
                "--extra-listen",
                "tcp://127.0.0.1:0",
            ];
            assert!(refused(&network).contains("cannot be used with --elevated"));
        }
        assert!(refused(&["--socket-mode", "0660"]).contains("not available on Windows"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert!(refused(&["--elevated"]).contains("--elevated is only available on Windows"));
        let server = started(home.path(), &["--socket-mode", "0660"]);
        host_identity(home.path());
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let mode = std::fs::metadata(endpoint).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o660);
        stop_server(server);
    }
}

#[test]
fn a_server_listens_on_the_endpoint_it_is_given() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let chosen = paneflow_home::host_endpoint_path(elsewhere.path());
    let server = started(home.path(), &["--endpoint", chosen.to_str().unwrap()]);
    let deadline = Instant::now() + PATIENCE;
    let mut client = loop {
        match Control::open(chosen.as_path(), &current(), PATIENCE) {
            Ok(Opened::Welcome(client)) => break client,
            _ => assert!(Instant::now() < deadline, "the endpoint never answered"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let status = asked(&mut client, "server.status", json!({}));
    assert_eq!(
        status["listeners"][0]["endpoint"],
        chosen.to_str().unwrap(),
        "{status}"
    );
    asked(&mut client, "server.stop", json!({}));
    drop(client);
    assert!(await_exit(server));
}

fn started_with(home: &Path, name: &str, value: &Path) -> Server {
    let child = Command::new(server_executable())
        .arg("--home")
        .arg(home)
        .arg("serve")
        .env(name, value)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    Server {
        home: home.to_path_buf(),
        child: Some(child),
    }
}

#[test]
fn a_variable_chooses_the_configuration_of_the_server() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("mine.lua");
    std::fs::write(
        &config,
        "paneflow.action{ name = 'first', title = 'First', run = function() end }\n",
    )
    .unwrap();
    let server = started_with(home.path(), "PANEFLOW_CONFIG", &config);
    host_identity(home.path());
    await_call(home.path(), |client| {
        let answer = client.call("config.status", json!({})).unwrap();
        answer["payload"]["actions"] == 1 && answer["payload"]["path"] == config.to_str().unwrap()
    });
    stop_server(server);
}

#[cfg(unix)]
#[test]
fn a_variable_chooses_the_folder_of_the_server_socket() {
    use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
    let home = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let server = started_with(home.path(), "PANEFLOW_RUNTIME_DIR", runtime.path());
    let deadline = Instant::now() + PATIENCE;
    let mut client = loop {
        let mut folders = vec![runtime.path().to_path_buf()];
        let mut answered = None;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                    Ok(kind) if kind.is_socket() => {
                        if let Ok(Opened::Welcome(client)) =
                            Control::open(entry.path().as_path(), &current(), PATIENCE)
                        {
                            answered = Some(client);
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(client) = answered {
            break client;
        }
        assert!(
            Instant::now() < deadline,
            "no server answers in the chosen folder"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    asked(&mut client, "server.stop", json!({}));
    drop(client);
    assert!(await_exit(server));
}

#[cfg(windows)]
fn link_folder(link: &Path, target: &Path) {
    let made = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .args([link, target])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

#[cfg(unix)]
fn link_folder(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

const ONE_ACTION: &str =
    "paneflow.action{ name = 'first', title = 'First', run = function() end }\n";

fn refused_start(home: &Path, command: &mut Command) -> String {
    let log = home.join("refused.log");
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut server = Server {
        home: home.to_path_buf(),
        child: Some(child),
    };
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = server.child.as_mut().unwrap().try_wait().unwrap() {
            break status;
        }
        let endpoint = paneflow_home::host_endpoint_path(home);
        assert!(
            Control::open(endpoint.as_path(), &current(), PATIENCE).is_err(),
            "a server runs {command:?}"
        );
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    };
    server.child = None;
    assert!(!status.success());
    std::fs::read_to_string(&log).unwrap()
}

#[test]
fn a_relative_path_in_the_configuration_variable_stops_the_start() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("mine.lua"), ONE_ACTION).unwrap();
    let mut command = Command::new(server_executable());
    command
        .current_dir(home.path())
        .arg("--home")
        .arg(home.path())
        .arg("serve")
        .env("PANEFLOW_CONFIG", "mine.lua");
    let said = refused_start(home.path(), &mut command);
    assert!(
        said.contains("PANEFLOW_CONFIG") && said.contains("absolute path"),
        "{said}"
    );
}

#[test]
fn a_server_refuses_to_start_from_a_configuration_a_sandboxed_pane_could_write() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let write = |folder: &Path| {
        std::fs::create_dir_all(folder).unwrap();
        let file = folder.join("mine.lua");
        std::fs::write(&file, ONE_ACTION).unwrap();
        file
    };
    let outside = write(project.path());
    let worktree = write(&home.path().join("worktrees").join("app").join("one"));
    let session_data = write(&home.path().join("host").join("session-data").join("one"));
    std::fs::create_dir(home.path().join("lua")).unwrap();
    link_folder(&home.path().join("lua").join("linked"), project.path());
    let linked = home.path().join("lua").join("linked").join("mine.lua");
    let twice = home.path().join("twice.lua");
    std::fs::hard_link(&outside, &twice).unwrap();
    for file in [&outside, &worktree, &session_data, &linked, &twice] {
        for by_flag in [true, false] {
            let mut command = Command::new(server_executable());
            command.arg("--home").arg(home.path()).arg("serve");
            if by_flag {
                command.arg("--config").arg(file);
            } else {
                command.env("PANEFLOW_CONFIG", file);
            }
            let said = refused_start(home.path(), &mut command);
            assert!(said.contains("sandboxed pane"), "{said}");
        }
    }
}

#[test]
fn a_reload_never_follows_a_chosen_configuration_out_of_the_state_home() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let kept = home.path().join("lua").join("kept");
    std::fs::create_dir_all(&kept).unwrap();
    let config = kept.join("mine.lua");
    std::fs::write(&config, ONE_ACTION).unwrap();
    std::fs::write(
        project.path().join("mine.lua"),
        format!("{ONE_ACTION}paneflow.action{{ name = 'second', title = 'Second', run = function() end }}\n"),
    )
    .unwrap();
    let server = started(home.path(), &["--config", config.to_str().unwrap()]);
    await_call(home.path(), |client| {
        asked(client, "config.status", json!({}))["actions"] == 1
    });
    std::fs::remove_dir_all(&kept).unwrap();
    link_folder(&kept, project.path());
    let mut client = control(home.path());
    let refused = asked(&mut client, "config.reload", json!({}));
    assert_eq!(refused["ok"], false, "{refused}");
    let said = refused["problems"][0]["message"].as_str().unwrap();
    assert!(said.contains("sandboxed pane"), "{refused}");
    let actions = asked(&mut client, "action.list", json!({}));
    assert!(!actions.to_string().contains("second"), "{actions}");
    drop(client);
    stop_server(server);
}

#[test]
fn a_chosen_configuration_requires_only_the_modules_of_the_state_home() {
    let home = tempfile::tempdir().unwrap();
    let kept = home.path().join("lua").join("kept");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(
        home.path().join("lua").join("shared.lua"),
        "return 'shared'",
    )
    .unwrap();
    std::fs::write(kept.join("beside.lua"), "return 'beside'").unwrap();
    let config = kept.join("mine.lua");
    std::fs::write(
        &config,
        "local found = pcall(require, 'beside')\npaneflow.action{ name = require('shared') .. tostring(found), title = 'First', run = function() end }\n",
    )
    .unwrap();
    let server = started(home.path(), &["--config", config.to_str().unwrap()]);
    await_call(home.path(), |client| {
        asked(client, "action.list", json!({}))
            .to_string()
            .contains("sharedfalse")
    });
    stop_server(server);
}
