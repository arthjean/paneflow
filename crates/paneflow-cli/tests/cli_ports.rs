#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::cli_headless::{command, configured_home};
use crate::support::ServerProcess;

const PATIENCE: Duration = Duration::from_secs(60);

#[test]
#[ignore = "helper program that holds a port until its terminal says a line"]
fn hold_a_port() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    println!("holds {}", listener.local_addr().unwrap());
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn text(home: &Path, args: &[&str]) -> String {
    let output = command(home, args)
        .env_remove(paneflow_home::SERVER_ENV)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "paneflow {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn until(home: &Path, args: &[&str], wanted: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let shown = text(home, args);
        if wanted(&shown) {
            return shown;
        }
        assert!(Instant::now() < deadline, "paneflow {args:?}: {shown}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn ports_prints_what_a_pane_listens_on_here_and_on_another_server() {
    let served = configured_home(serde_json::json!({}));
    let elsewhere = configured_home(serde_json::json!({}));
    let _server = ServerProcess::start(served.path());
    let cwd = served.path().to_str().unwrap();
    text(served.path(), &["new", "--name", "web", "--cwd", cwd]);
    let listed: Value = serde_json::from_str(&text(served.path(), &["ls", "--json"])).unwrap();
    let pane = listed["surfaces"][0]["surface_id"].to_string();
    assert_eq!(text(served.path(), &["ports", &pane]).trim(), "(no ports)");

    let helper = format!(
        "{} --exact {} --ignored --nocapture",
        std::env::current_exe().unwrap().display(),
        crate::child::name(hold_a_port),
    );
    text(served.path(), &["send", &pane, &helper, "--submit"]);
    let shown = until(served.path(), &["read", &pane], |shown| {
        shown.contains("holds 127.0.0.1:")
    });
    let port: String = shown
        .split("holds 127.0.0.1:")
        .nth(1)
        .unwrap()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();

    let url = paneflow_home::server_url(&paneflow_home::host_endpoint_path(served.path()));
    for (home, at) in [(served.path(), None), (elsewhere.path(), Some(&url))] {
        let ports = |rest: &[&str]| {
            let mut args = at.map_or_else(Vec::new, |url| vec!["-S", url.as_str()]);
            args.extend(["ports", &pane]);
            args.extend(rest);
            text(home, &args)
        };
        let table = ports(&[]);
        let row = table.lines().nth(1).unwrap();
        let cells: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(cells[..2], [port.as_str(), "127.0.0.1"], "{table}");
        assert!(cells[3].starts_with("integration"), "{table}");
        let reply: Value = serde_json::from_str(&ports(&["--json"])).unwrap();
        assert_eq!(reply["status"], "ok", "{reply}");
        assert_eq!(reply["ports"][0]["port"].to_string(), port);
        assert_eq!(reply["ports"][0]["pid"].to_string(), cells[2]);
    }
    text(served.path(), &["send", &pane, "done", "--submit"]);
    until(served.path(), &["ports", &pane], |shown| {
        shown.trim() == "(no ports)"
    });
}
