#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use paneflow_host::work_counters::{PROCESS_IDENTITY_KEY, PROCESS_LISTINGS, process_identity};
use serde_json::{Value, json};

use crate::support;
use support::InProcessServer;

fn paneflow(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command.output().expect("the paneflow CLI runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn help(server: &InProcessServer) -> Value {
    paneflow_wire::client::get(
        &server.endpoint(),
        paneflow_api::help::HELP_PATH,
        Duration::from_secs(10),
    )
    .expect("the server answers GET /api/help")
    .json()
    .expect("the help is JSON")
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn apple_diagnostics_report_local_readability_without_altering_files() {
    let home = tempfile::tempdir().unwrap();
    let server = InProcessServer::start(home.path());
    let file = home.path().join("readable.txt");
    let missing = home.path().join("missing.txt");
    std::fs::write(&file, b"sample").unwrap();
    let call = |method: &str, args: Value| {
        paneflow(
            home.path(),
            &["api", "call", method, "--args", &args.to_string()],
        )
    };
    let read = |method, args| {
        let output = call(method, args);
        assert!(output.status.success(), "{}", stderr(&output));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let grant = "server.apple.grant_file_access";
    assert_eq!(
        read("server.apple.privacy_status", json!({})),
        json!({"services":[]})
    );
    assert_eq!(read(grant, json!({"files":[]})), json!({"files":[]}));
    let reply = read(
        grant,
        json!({"files":[
            {"path": file, "token": "ignored"},
            {"path": missing},
            {"path": "relative.txt"},
            {"path": home.path()},
        ]}),
    );
    let files = reply["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(files[0], json!({"path":file,"access":"readable"}));
    assert_eq!(files[3], json!({"path":home.path(),"access":"readable"}));
    for (index, path) in [(1, json!(missing)), (2, json!("relative.txt"))] {
        assert_eq!(files[index]["path"], path);
        assert_eq!(files[index]["access"], "denied");
        assert!(
            files[index]["message"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
    }
    let too_many = home.path().join("too-many.json");
    let files = json!({"files":vec![json!({"path":file}); 257]});
    std::fs::write(&too_many, files.to_string()).unwrap();
    let too_many = format!("@{}", too_many.display());
    let oversized = paneflow(home.path(), &["api", "call", grant, "--args", &too_many]);
    assert_eq!(oversized.status.code(), Some(1));
    assert!(stderr(&oversized).contains("256"));
    assert_eq!(std::fs::read(&file).unwrap(), b"sample");
    assert!(!missing.exists());
    server.stop();
}

#[test]
fn local_controls_refuse_a_paired_remote_window() {
    use std::sync::{Arc, atomic::AtomicBool};

    use interprocess::local_socket::traits::Listener as _;
    use paneflow_host::server::{RemoteAccess, bind_owner_only, remote_front_door};

    let home = tempfile::tempdir().unwrap();
    let server = InProcessServer::start(home.path());
    let remote = tempfile::tempdir().unwrap();
    let endpoint = paneflow_home::host_endpoint_path(remote.path());
    let door = remote_front_door(
        Arc::clone(&server.host),
        Arc::new(AtomicBool::new(false)),
        RemoteAccess::authenticated_app("fixture-device".into()),
    );
    let listener = bind_owner_only(&endpoint, "paneflow-local-controls").unwrap();
    let serving = std::thread::spawn(move || {
        for _ in 0..4 {
            let stream = listener.accept().unwrap();
            door.serve(paneflow_wire::Duplex::accepted(stream, Vec::new()).unwrap());
        }
    });
    let call = |method, payload| {
        paneflow_wire::client::call_once(
            &endpoint,
            &json!({"api_revision": paneflow_api::history::API_REVISION, "method": method, "payload": payload}),
            Duration::from_secs(10),
        )
        .unwrap()
        .json()
        .unwrap()
    };
    let described = call("server.status", json!({}));
    assert_eq!(
        described["payload"]["pid"],
        std::process::id(),
        "{described}"
    );
    for (method, params) in [
        ("server.apple.privacy_status", json!({})),
        ("server.apple.grant_file_access", json!({"files":[]})),
        (
            "session.reconnect",
            json!({"session": "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6"}),
        ),
    ] {
        let answer = call(method, params);
        assert_eq!(answer["error"]["code"], "refused", "{method}: {answer}");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Local control"),
            "{method}: {answer}"
        );
    }
    serving.join().unwrap();
    server.stop();
}

#[test]
fn server_status_reads_the_running_process_without_starting_one() {
    let home = tempfile::tempdir().unwrap();
    let missing = paneflow(home.path(), &["server", "status"]);
    assert_eq!(missing.status.code(), Some(1), "{}", stderr(&missing));
    assert!(stderr(&missing).contains("no running Paneflow server"));
    let server = InProcessServer::start(home.path());
    let read = |args: &[&str]| {
        let output = paneflow(home.path(), args);
        assert!(output.status.success(), "{}", stderr(&output));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let mut api = read(&["api", "call", "server.status"]);
    PROCESS_LISTINGS.increment();
    let mut cli = read(&["server", "status"]);
    assert_eq!(cli["pid"], std::process::id());
    assert_eq!(cli["build_id"], server.worker().worker().identity.build_id);
    assert!(cli["uptime_ms"].take().as_u64().unwrap() >= api["uptime_ms"].take().as_u64().unwrap());
    let api_counters = api["counters"].take();
    let cli_counters = cli["counters"].take();
    assert_eq!(cli, api);

    let host_counters = server.host.work_counters();
    let worker_counters = server.worker().worker().work_counters();
    let expected_keys: BTreeSet<_> = host_counters
        .as_object()
        .unwrap()
        .keys()
        .chain(worker_counters.as_object().unwrap().keys())
        .collect();
    for counters in [&api_counters, &cli_counters] {
        assert_eq!(counters[PROCESS_IDENTITY_KEY], json!(process_identity()));
        let keys: BTreeSet<_> = counters.as_object().unwrap().keys().collect();
        assert_eq!(expected_keys, keys);
    }
    for key in expected_keys {
        if key == PROCESS_IDENTITY_KEY {
            continue;
        }
        let before = api_counters[key].as_u64().unwrap();
        let after = cli_counters[key].as_u64().unwrap();
        assert!(
            after >= before,
            "{key} went backwards from {before} to {after}"
        );
    }
    assert!(
        cli_counters["process_listings"].as_u64().unwrap()
            > api_counters["process_listings"].as_u64().unwrap()
    );
    server.stop();
}

#[test]
fn api_list_prints_every_method_the_server_describes_with_its_description_and_no_owner() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let described = help(&server);
    let methods = described["methods"].as_array().expect("methods");

    let listed = paneflow(home.path(), &["api", "list"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    let text = stdout(&listed);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), methods.len(), "{text}");
    for method in methods {
        let name = method["name"].as_str().expect("a name");
        let description = method["description"].as_str().expect("a description");
        let line = lines
            .iter()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("{name} is not listed:\n{text}"));
        assert_eq!(
            line.split_once(name).map(|(_, rest)| rest.trim()),
            Some(description),
            "{line}"
        );
    }
    for line in &lines {
        let second = line.split_whitespace().nth(1);
        assert!(
            !matches!(second, Some("window" | "worker" | "host")),
            "a line names an owner process: {line}"
        );
    }

    let as_json = paneflow(home.path(), &["api", "list", "--json"]);
    let rows: Value = serde_json::from_slice(&as_json.stdout).expect("JSON descriptors");
    assert_eq!(rows, described["methods"]);
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("owner").is_none())
    );
    server.stop();
}

#[test]
fn api_describe_prints_the_argument_and_result_schemas_of_api_help() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let described = help(&server);
    let read = described["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|method| method["name"] == "surface.read")
        .expect("surface.read is described")
        .clone();

    let output = paneflow(home.path(), &["api", "describe", "surface.read"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Parameters:"), "{text}");
    assert!(text.contains("Result fields:"), "{text}");
    for field in read["params"]["properties"]
        .as_object()
        .expect("argument properties")
        .keys()
    {
        assert!(
            text.contains(field.as_str()),
            "{field} missing from\n{text}"
        );
    }
    for field in read["result"]["properties"]
        .as_object()
        .expect("result properties")
        .keys()
    {
        assert!(
            text.contains(field.as_str()),
            "{field} missing from\n{text}"
        );
    }

    let as_json = paneflow(home.path(), &["api", "describe", "surface.read", "--json"]);
    let printed: Value = serde_json::from_slice(&as_json.stdout).expect("JSON description");
    assert_eq!(printed["params"], read["params"]);
    assert_eq!(printed["result"], read["result"]);
    server.stop();
}

#[test]
fn api_describe_prints_the_payload_and_examples_of_every_event_of_api_help() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let described = help(&server);
    let events = described["events"].as_array().unwrap();
    let listed = paneflow(home.path(), &["api", "list", "--events", "--json"]);
    let printed: Value = serde_json::from_slice(&listed.stdout).expect("JSON events");
    assert_eq!(&printed, &described["events"]);

    let owner = events
        .iter()
        .find(|event| event["name"] == "surface_owner_changed")
        .expect("the event is described");
    let as_json = paneflow(
        home.path(),
        &["api", "describe", "surface_owner_changed", "--json"],
    );
    let printed: Value = serde_json::from_slice(&as_json.stdout).expect("JSON description");
    assert_eq!(&printed, owner);
    let output = paneflow(home.path(), &["api", "describe", "surface_owner_changed"]);
    let text = stdout(&output);
    for field in owner["payload"]["properties"].as_object().unwrap().keys() {
        assert!(
            text.contains(field.as_str()),
            "{field} missing from\n{text}"
        );
    }
    assert!(text.contains(&owner["examples"][0].to_string()), "{text}");

    let both = paneflow(home.path(), &["api", "describe", "client.perform"]);
    let text = stdout(&both);
    assert!(text.contains("Result fields:"), "{text}");
    assert!(text.contains("client.perform (event)"), "{text}");
    assert!(text.contains("  rule: "), "{text}");
    let local = paneflow(home.path(), &["api", "describe", "server.pairing.list"]);
    assert!(stdout(&local).contains("  local: "), "{}", stdout(&local));
    server.stop();
}

#[test]
fn api_call_prints_the_result_and_reports_refusals_with_their_code() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());

    let created = paneflow(
        home.path(),
        &[
            "api",
            "call",
            "workspace.create",
            "--args",
            r#"{"name": "from-args"}"#,
            "name=from-pair",
        ],
    );
    assert_eq!(created.status.code(), Some(0), "{}", stderr(&created));
    let created: Value = serde_json::from_slice(&created.stdout).expect("JSON result");
    let listed = paneflow(home.path(), &["api", "call", "workspace.list"]);
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    let listed: Value = serde_json::from_slice(&listed.stdout).expect("JSON result");
    let titles: Vec<&str> = listed["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .filter_map(|workspace| workspace["title"].as_str())
        .collect();
    assert!(
        titles.contains(&"from-pair") && !titles.contains(&"from-args"),
        "the pair overrides the --args key: {listed} (created {created})"
    );

    let unknown = paneflow(home.path(), &["api", "call", "surface.teleport"]);
    assert_ne!(unknown.status.code(), Some(0));
    assert!(
        stderr(&unknown).contains("method_not_found"),
        "{}",
        stderr(&unknown)
    );
    assert!(unknown.stdout.is_empty());

    let missing = paneflow(
        home.path(),
        &[
            "api",
            "call",
            "session.stop",
            "session=00000000-0000-4000-8000-000000000000",
        ],
    );
    assert_ne!(missing.status.code(), Some(0));
    let message = stderr(&missing);
    assert!(message.contains("not_found"), "{message}");
    assert!(missing.stdout.is_empty());

    let mistyped = paneflow(home.path(), &["api", "call", "surface.read", "lines=many"]);
    assert_ne!(mistyped.status.code(), Some(0));
    assert!(
        stderr(&mistyped).contains("'lines'"),
        "{}",
        stderr(&mistyped)
    );
    server.stop();
}

#[test]
fn the_retired_socket_variable_points_to_paneflow_server() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let retired = if cfg!(windows) {
        r"\\.\pipe\paneflow-retired"
    } else {
        "/tmp/paneflow-retired.sock"
    };
    let output = Command::new(crate::paneflow_executable())
        .args(["api", "list"])
        .env(paneflow_home::HOME_ENV, home.path())
        .env("PANEFLOW_SOCKET_PATH", retired)
        .env_remove(paneflow_home::SERVER_ENV)
        .output()
        .expect("the paneflow CLI runs");
    assert!(output.status.success(), "{}", stderr(&output));
    let warned = stderr(&output);
    assert!(
        warned.contains("PANEFLOW_SOCKET_PATH") && warned.contains("PANEFLOW_SERVER"),
        "{warned}"
    );
    let quiet = paneflow(home.path(), &["api", "list"]);
    assert!(
        !stderr(&quiet).contains("PANEFLOW_SOCKET_PATH"),
        "{}",
        stderr(&quiet)
    );
    server.stop();
}

fn tmux_shim(dir: &Path) -> std::path::PathBuf {
    let shim = dir.join(format!("tmux{}", std::env::consts::EXE_SUFFIX));
    let binary = Path::new(crate::paneflow_executable());
    if std::fs::hard_link(binary, &shim).is_err() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(binary, &shim).expect("a tmux link to the binary");
        #[cfg(not(unix))]
        std::fs::copy(binary, &shim).expect("a tmux copy of the binary");
    }
    shim
}

#[test]
fn the_tmux_shim_is_answered_by_the_server() {
    let home = tempfile::tempdir().expect("a temporary home");
    let tools = tempfile::tempdir().expect("a tool directory");
    let server = InProcessServer::start(home.path());
    let mut command = Command::new(tmux_shim(tools.path()));
    command
        .args(["display-message", "-p", "#{pane_id}"])
        .env(paneflow_home::HOME_ENV, home.path())
        .env_remove("PANEFLOW_SOCKET_PATH");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    let output = command
        .env("PANEFLOW_TMUX_TEAM", "review")
        .env("PANEFLOW_SURFACE_ID", "7")
        .output()
        .expect("the tmux shim runs");
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("a team pane can only speak for itself"),
        "{}",
        stderr(&output)
    );
    server.stop();
}

#[test]
fn the_client_commands_name_a_client_by_its_label_or_by_the_environment() {
    use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
    use paneflow_wire::client::{Control, Opened, hello};
    let home = tempfile::tempdir().unwrap();
    let server = InProcessServer::start(home.path());
    let window = |label: &str| {
        let mut greeting = hello(API_REVISION, API_MIN_REVISION, None);
        greeting["client"]["kind"] = json!("app");
        let opened = Control::open(&server.endpoint(), &greeting, Duration::from_secs(30)).unwrap();
        let Opened::Welcome(mut window) = opened else {
            panic!("the window is not welcome")
        };
        window
            .call("client.set_label", json!({"label": label}))
            .unwrap();
        window
    };
    let (mut desk, laptop) = (window("desk"), window("laptop"));
    let desk_id = desk.client_id().to_string();
    let run = |args: &[&str], named: Option<&str>| {
        let mut command = Command::new(crate::paneflow_executable());
        command
            .args(args)
            .env(paneflow_home::HOME_ENV, home.path())
            .env_remove("PANEFLOW_SOCKET_PATH")
            .env_remove("PANEFLOW_CLIENT");
        for key in paneflow_host::env::PANE_CONTEXT_ENV {
            command.env_remove(key);
        }
        if let Some(named) = named {
            command.env("PANEFLOW_CLIENT", named);
        }
        command.output().unwrap()
    };
    let listed = stdout(&run(&["client", "list"], None));
    assert!(
        listed.contains("desk") && listed.contains("laptop"),
        "{listed}"
    );
    let unnamed = run(&["client", "inspect"], None);
    assert!(!unnamed.status.success());
    assert!(
        stderr(&unnamed).contains("name one with --client"),
        "{}",
        stderr(&unnamed)
    );
    let inspected = run(&["client", "inspect"], Some("laptop"));
    let inspected: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(inspected["client"]["client_id"], laptop.client_id());
    for args in [
        &["client", "perform", "counters", "--client", "desk"][..],
        &["--client", "desk", "client", "perform", "counters"][..],
    ] {
        let performed = std::thread::scope(|scope| {
            let running = scope.spawn(|| run(args, Some("laptop")));
            let request = loop {
                let event = desk.event().unwrap();
                if event["payload"]["type"] == paneflow_api::methods::events::CLIENT_PERFORM {
                    break event["payload"].clone();
                }
            };
            let request = request.get("payload").unwrap_or(&request);
            assert_eq!(request["action"], "counters", "{request}");
            assert_eq!(request["origin"], "cli", "{request}");
            desk.call(
                "client.reply",
                json!({"request_id": request["request_id"], "result": {"zoomed": true}}),
            )
            .unwrap();
            running.join().unwrap()
        });
        let answer: Value = serde_json::from_slice(&performed.stdout).unwrap();
        assert_eq!(
            answer,
            json!({"result": {"zoomed": true}, "performed_by": desk_id})
        );
    }
    server.stop();
}

#[test]
fn api_call_attaches_the_selected_workspace_and_binds_its_parameter() {
    let home = tempfile::tempdir().unwrap();
    let server = InProcessServer::start(home.path());
    let read = |args: &[&str]| {
        let output = paneflow(home.path(), args);
        assert!(output.status.success(), "{}", stderr(&output));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let alpha = read(&["new", "--name", "alpha"]);
    let beta = read(&["new", "--name", "beta"]);
    let alpha = &alpha["workspace_id"];
    let beta = &beta["workspace_id"];
    assert_eq!(
        read(&["api", "call", "workspace.view", "--session", "alpha"])["workspace_id"],
        *alpha,
    );
    let clients = read(&["api", "call", "workspace.list_clients", "--session", "beta"]);
    assert!(
        clients["clients"].as_array().unwrap().iter().any(|client| {
            client["info"]["name"] == "paneflow-cli" && client["connection_state"] == "connected"
        }),
        "{clients}"
    );
    let conflict = paneflow(
        home.path(),
        &[
            "api",
            "call",
            "workspace.view",
            "--session",
            "alpha",
            &format!("workspace_id={beta}"),
        ],
    );
    assert_eq!(conflict.status.code(), Some(3), "{}", stderr(&conflict));
    assert!(stderr(&conflict).contains("workspace_id does not match --session"));
    server.stop();
}
