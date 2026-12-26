use crate::cli_headless::{command, configured_home, start_remote_server};
use crate::support::InProcessServer;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

fn run(home: &Path, args: &[&str]) -> Output {
    command(home, args)
        .env_remove("PANEFLOW_CLIENT")
        .output()
        .expect("the CLI runs")
}

fn text(home: &Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{args:?} returned {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn output(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&text(home, args)).unwrap()
}

fn id(value: &Value, key: &str) -> String {
    value[key].as_u64().unwrap().to_string()
}

#[test]
fn navigation_lists_and_moves_workspaces_and_tabs_and_validates_every_close_target() {
    let root = configured_home(json!({}));
    let home = root.path();
    let _server = InProcessServer::start(home);
    let first = output(home, &["new", "--name", "alpha"]);
    let second = output(home, &["session", "new", "beta", "--json"]);
    let alpha = id(&first, "workspace_id");
    let beta = id(&second, "workspace_id");
    let alpha_tab = id(&first["tabs"][0], "tab_id");
    let beta_tab = id(&second["tabs"][0], "tab_id");
    assert_eq!(
        output(home, &["session", "ls", "--json"]),
        output(home, &["session", "list", "--json"])
    );
    assert_eq!(
        text(home, &["session", "ls", "--quiet", "--short"])
            .lines()
            .collect::<Vec<_>>(),
        [alpha.as_str(), beta.as_str()]
    );
    assert!(text(home, &["session", "ls", "--quiet", "--short=false"]).contains("workspace:"));
    assert!(output(home, &["ls", "--json"])["surfaces"].is_array());
    assert!(text(home, &["ls", "--quiet", "--short=false"]).contains("surface:"));
    assert!(text(home, &["ls", "--short"]).contains("CWD"));
    let inspect = output(home, &["session", "inspect", "alpha", "--json"]);
    assert_eq!(inspect["workspace"]["workspace_id"], first["workspace_id"]);
    assert!(inspect["clients"].is_array());

    text(home, &["session", "move", "beta", "--before", "alpha"]);
    assert!(text(home, &["session", "ls", "--quiet", "--short"]).starts_with(&beta));
    text(home, &["session", "move", "beta", "--after", "alpha"]);
    assert!(text(home, &["session", "ls", "--quiet", "--short"]).starts_with(&alpha));
    text(home, &["session", "move", "alpha", "--index", "99"]);
    assert!(text(home, &["session", "ls", "--quiet", "--short"]).starts_with(&beta));
    text(home, &["session", "rename", "beta", "alpha"]);
    assert!(!run(home, &["session", "kill", "alpha"]).status.success());
    assert!(
        !run(home, &["session", "kill", &beta, "does-not-exist"])
            .status
            .success()
    );
    assert_eq!(
        output(home, &["session", "ls", "--json"])["workspaces"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let logs = output(
        home,
        &[
            "window",
            "new",
            "logs",
            "--session",
            &alpha,
            "--focus=false",
            "--json",
        ],
    );
    let logs_id = id(&logs, "tab_id");
    let work = output(
        home,
        &[
            "window",
            "new",
            "work",
            "--session",
            &alpha,
            "--focus=false",
            "--json",
        ],
    );
    let work_id = id(&work, "tab_id");
    let windows = || output(home, &["window", "list", "--session", &alpha, "--json"]);
    assert_eq!(windows()["tabs"][0]["active"], true);
    assert_eq!(
        output(home, &["window", "ls", "--all", "--json"])["tabs"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(
        text(
            home,
            &["window", "ls", "--session", &alpha, "--quiet", "--short"]
        )
        .lines()
        .any(|id| id == logs_id)
    );
    let inspected = output(
        home,
        &["window", "inspect", "logs", "--session", &alpha, "--json"],
    );
    assert_eq!(id(&inspected["tab"], "tab_id"), logs_id);
    text(
        home,
        &[
            "window",
            "move",
            "work",
            "--before",
            "logs",
            "--session",
            &alpha,
        ],
    );
    assert_eq!(id(&windows()["tabs"][1], "tab_id"), work_id);
    text(
        home,
        &[
            "window",
            "move",
            "work",
            "--after",
            "logs",
            "--session",
            &alpha,
        ],
    );
    assert_eq!(id(&windows()["tabs"][2], "tab_id"), work_id);
    text(
        home,
        &[
            "window",
            "move",
            "work",
            "--index",
            "1",
            "--session",
            &alpha,
        ],
    );
    assert_eq!(id(&windows()["tabs"][0], "tab_id"), work_id);
    text(home, &["window", "focus", &work_id, "--session", &alpha]);
    text(
        home,
        &["window", "focus", "prev", "--wrap", "--session", &alpha],
    );
    assert_eq!(id(&windows()["tabs"][2], "tab_id"), logs_id);
    assert_eq!(windows()["tabs"][2]["active"], true);
    text(
        home,
        &["window", "rename", "renamed logs", "--session", &alpha],
    );
    assert_eq!(windows()["tabs"][2]["name"], "renamed logs");
    let original_session = logs["session"].clone();
    text(
        home,
        &[
            "window",
            "move",
            &logs_id,
            "--session",
            &alpha,
            "--to",
            &beta,
            "--before",
            &beta_tab,
            "--focus",
        ],
    );
    let beta_tabs = output(home, &["window", "ls", "--session", &beta, "--json"]);
    assert_eq!(id(&beta_tabs["tabs"][0], "tab_id"), logs_id);
    assert_eq!(beta_tabs["tabs"][0]["active"], true);
    let moved = output(
        home,
        &["window", "inspect", &logs_id, "--session", &beta, "--json"],
    );
    assert_eq!(
        moved["tab"]["panes"][0]["surface"]["session"],
        original_session
    );

    assert!(
        !run(home, &["window", "close", &logs_id, "--session", &alpha])
            .status
            .success()
    );
    assert!(
        !run(
            home,
            &["window", "close", &logs_id, "missing", "--session", &beta]
        )
        .status
        .success()
    );
    assert_eq!(
        output(home, &["window", "ls", "--session", &beta, "--json"]),
        beta_tabs
    );
    text(home, &["window", "close", &logs_id, "--session", &beta]);
    assert_eq!(
        output(home, &["window", "ls", "--session", &beta, "--json"])["tabs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    text(home, &["session", "kill", &beta]);
    assert!(
        output(
            home,
            &[
                "window",
                "inspect",
                &alpha_tab,
                "--session",
                &alpha,
                "--json"
            ]
        )["tab"]
            .is_object()
    );
}

#[test]
fn navigation_creation_preserves_argv_cwd_environment_and_completed_terminal() {
    let root = configured_home(json!({}));
    let home = root.path();
    let _server = InProcessServer::start(home);
    let dir = tempfile::tempdir().unwrap();
    let working = dir.path().to_str().unwrap();
    let argv: &[&str] = if cfg!(windows) {
        &["cmd.exe", "/d", "/c", "echo %PF_NAV_TOKEN%&cd"]
    } else {
        &["/bin/sh", "-c", "printf '%s\n' \"$PF_NAV_TOKEN\"; pwd"]
    };
    for (command, label) in [(&["new"][..], "top"), (&["session", "new"][..], "nested")] {
        let mut args = command.to_vec();
        args.extend([
            label,
            "--window",
            "first tab",
            "--cwd",
            working,
            "--env",
            "PF_NAV_TOKEN=terminal-proof",
            "--keep-open",
            "--shell",
            "none",
            "--json",
            "--",
        ]);
        args.extend(argv);
        let created = output(home, &args);
        let workspace = id(&created, "workspace_id");
        let first = output(home, &["window", "ls", "--session", &workspace, "--json"]);
        assert_eq!(first["tabs"][0]["name"], "first tab");
        wait_for_output(home, &id(&created, "surface_id"), working);
    }

    let mut args = vec![
        "window",
        "new",
        "diagnostics",
        "--session",
        "top",
        "--cwd",
        working,
        "--keep-open",
        "--env",
        "PF_NAV_TOKEN=terminal-proof",
        "--json",
        "--",
    ];
    args.extend(argv);
    let created = output(home, &args);
    wait_for_output(home, &id(&created, "surface_id"), working);
}

fn wait_for_output(home: &Path, surface: &str, working: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let terminal = text(home, &["read", surface]);
        if terminal.lines().any(|line| line.trim() == "terminal-proof")
            && terminal.to_lowercase().contains(&working.to_lowercase())
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "output from {surface}: {terminal:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn navigation_creates_terminals_on_the_selected_saved_host() {
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let source = configured_home(json!({}));
    let remote = configured_home(json!({
        "server": { "allow_anonymous": true, "listen": [format!("tcp://{address}")] }
    }));
    let _source_server = start_remote_server(source.path());
    let _remote_server = start_remote_server(remote.path());
    let local = source.path();
    text(local, &["hosts", "add", "lab", &format!("ws://{address}")]);
    text(remote.path(), &["new", "--name", "remote"]);
    let remote_sessions = || {
        let report = output(remote.path(), &["api", "call", "session.list"]);
        report["sessions"].as_array().unwrap().len()
    };
    let initial = remote_sessions();
    for (index, (command, label)) in [
        (&["new"][..], "top"),
        (&["session", "new"][..], "nested"),
        (&["window", "new", "--session", "top"][..], "remote tab"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut args = command.to_vec();
        args.extend([label, "--host", "lab", "--json"]);
        let created = output(local, &args);
        let surface = id(&created, "surface_id");
        let described = output(local, &["surface", "describe", &surface]);
        assert!(described["surface"]["host"].is_string(), "{described}");
        assert_eq!(remote_sessions(), initial + index + 1);
    }

    let before = output(local, &["session", "ls", "--json"]);
    assert!(
        !run(local, &["new", "unused", "--host", "missing-host"])
            .status
            .success()
    );
    assert_eq!(output(local, &["session", "ls", "--json"]), before);
}

#[test]
fn navigation_launches_the_command_after_the_interactive_startup_file() {
    let root = configured_home(json!({}));
    let home = root.path();
    let _server = InProcessServer::start(home);
    let account = tempfile::tempdir().unwrap();
    std::fs::write(
        account.path().join(".bashrc"),
        "export PF_NAV_RC=interactive-startup-proof\n",
    )
    .unwrap();
    let isolated = format!("HOME={}", account.path().display()).replace('\\', "/");
    let bash = if cfg!(windows) {
        let core = paneflow_git::fixture::run(home, &["--exec-path"]);
        Path::new(core.trim())
            .ancestors()
            .map(|folder| folder.join("bin").join("bash.exe"))
            .find(|path| path.is_file())
            .unwrap()
    } else {
        "bash".into()
    };
    for (command, label) in [
        (&["new"][..], "top"),
        (&["session", "new"][..], "nested"),
        (
            &["window", "new", "--session", "top"][..],
            "interactive tab",
        ),
    ] {
        let mut args = command.to_vec();
        args.extend([
            label,
            "--shell",
            bash.to_str().unwrap(),
            "--interactive",
            "--keep-open",
            "--env",
            &isolated,
            "--json",
            "--",
            "/usr/bin/printenv",
            "PF_NAV_RC",
        ]);
        let created = output(home, &args);
        let surface = id(&created, "surface_id");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let terminal = text(home, &["read", &surface]);
            if terminal
                .lines()
                .any(|line| line.trim() == "interactive-startup-proof")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "output from {surface}: {terminal:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn navigation_client_list_can_filter_apps_scope_to_a_session_and_inspect_positionally() {
    let root = configured_home(json!({}));
    let home = root.path();
    let server = InProcessServer::start(home);
    let created = output(home, &["new", "--name", "clients"]);
    let workspace_id = id(&created, "workspace_id");
    let app = Link::open(
        server.endpoint().as_path(),
        LinkHello::new("app", "display-fixture", "1"),
        |_, _| {},
    )
    .unwrap();
    app.call(
        "workspace.attach",
        json!({ "workspace_id": created["workspace_id"] }),
        Duration::from_secs(5),
    )
    .unwrap();
    app.call(
        "client.set_label",
        json!({"label":"display-fixture"}),
        Duration::from_secs(5),
    )
    .unwrap();
    let fixture_cli = Link::open(
        server.endpoint().as_path(),
        LinkHello::new("cli", "worker-fixture", "1"),
        |_, _| {},
    )
    .unwrap();
    let scoped = output(
        home,
        &["client", "ls", "--session", &workspace_id, "--json"],
    );
    assert_eq!(scoped["clients"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["clients"][0]["client_id"], app.client_id());
    let all = output(home, &["client", "ls", "--all", "--json"]);
    assert!(
        all["clients"]
            .as_array()
            .unwrap()
            .iter()
            .any(|client| client["client_id"] == fixture_cli.client_id())
    );
    assert_eq!(
        text(
            home,
            &["client", "ls", "--session", &workspace_id, "--quiet"]
        )
        .trim(),
        app.client_id()
    );
    let short = text(
        home,
        &[
            "client",
            "ls",
            "--session",
            &workspace_id,
            "--quiet",
            "--short",
        ],
    );
    assert!(app.client_id().ends_with(short.trim()));
    assert_eq!(
        output(home, &["client", "inspect", short.trim(), "--json"]),
        output(home, &["client", "inspect", "--client", &app.client_id()])
    );
    let global = output(home, &["--client", "display-fixture", "client", "inspect"]);
    assert_eq!(global["client"]["client_id"], app.client_id());
    let api = output(
        home,
        &[
            "--client",
            "display-fixture",
            "api",
            "call",
            "client.inspect",
        ],
    );
    assert_eq!(api["client"]["client_id"], app.client_id());
    let conflict = command(
        home,
        &[
            "--client",
            "display-fixture",
            "api",
            "call",
            "client.inspect",
            &format!("client_id={}", fixture_cli.client_id()),
        ],
    )
    .output()
    .unwrap();
    assert_eq!(conflict.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&conflict.stderr).contains("client_id does not match --client")
    );
}
