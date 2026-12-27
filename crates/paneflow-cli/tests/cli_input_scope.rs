use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::InProcessServer;

fn run(home: &Path, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

fn result(home: &Path, args: &[&str]) -> Value {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn terminal(home: &Path, workspace: &str, window: &str, argv: &[&str]) -> String {
    let mut args = vec![
        "run",
        "--session",
        workspace,
        "--window",
        window,
        "--label",
        "input",
        "--shell",
        "none",
        "--keep-open",
        "--split",
        "right",
        "--json",
        "--",
    ];
    args.extend_from_slice(argv);
    result(home, &args)["surface_id"].to_string()
}

fn await_capture(home: &Path, surface: &str, marker: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let captured = result(
            home,
            &[
                "capture", "--block", surface, "--trim", "--unwrap", "--json",
            ],
        );
        let output = captured["content"].as_str().unwrap();
        if output.contains(marker) {
            return output.to_owned();
        }
        assert!(Instant::now() < deadline, "{marker:?} not in {output:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn send_and_send_key_choose_the_named_pane_without_implicitly_submitting() {
    let profile = configured_home(json!({}));
    let home = profile.path();
    let server = InProcessServer::start(home);
    let (a, b) = if cfg!(windows) {
        let script = "[Console]::WriteLine('READ-READY'); while ($null -ne ($line = [Console]::ReadLine())) { [Console]::WriteLine('SAW:' + $line) }";
        ("powershell.exe", vec!["-NoProfile", "-Command", script])
    } else {
        let script = "printf 'READ-READY\\n'; while IFS= read -r line; do printf 'SAW:%s\\n' \"$line\"; done";
        ("/bin/sh", vec!["-c", script])
    };
    let mut argv = vec![a];
    argv.extend_from_slice(&b);
    for session in ["alpha", "beta"] {
        result(home, &["new", "--name", session]);
        result(
            home,
            &["window", "new", "shared", "--session", session, "--json"],
        );
    }
    result(
        home,
        &["window", "new", "other", "--session", "beta", "--json"],
    );
    let alpha = terminal(home, "alpha", "shared", &argv);
    let beta = terminal(home, "beta", "shared", &argv);
    let other = terminal(home, "beta", "other", &argv);
    for surface in [&alpha, &beta, &other] {
        await_capture(home, surface, "READ-READY");
    }

    let pending = result(
        home,
        &[
            "send",
            "--block",
            "input",
            "--session",
            "beta",
            "--window",
            "shared",
            "pending",
        ],
    );
    assert_eq!(pending["submitted"], false);
    let keyed = result(
        home,
        &[
            "send-key",
            "--block",
            "input",
            "--session",
            "beta",
            "--window",
            "shared",
            "x",
        ],
    );
    assert_eq!(keyed["sent"], true);
    let before = await_capture(home, &beta, "pendingx");
    assert!(!before.contains("SAW:pendingx"));
    let refused = run(
        home,
        &[
            "send-key",
            "--block",
            &beta,
            "--session",
            "alpha",
            "--window",
            "shared",
            "y",
        ],
    );
    assert!(!refused.status.success());
    let refused = run(
        home,
        &["send-key", "--block", &beta, "--action", "repeat", "enter"],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("would submit"));

    let released = result(
        home,
        &[
            "block",
            "send-key",
            "--block",
            "input",
            "--session",
            "beta",
            "--window",
            "shared",
            "--action",
            "release",
            "q",
        ],
    );
    assert_eq!(released["sent"], false);
    let submitted = result(
        home,
        &[
            "send",
            "--session",
            "beta",
            "--window",
            "shared",
            "--submit",
            "done",
        ],
    );
    assert_eq!(submitted["submitted"], true);
    await_capture(home, &beta, "SAW:pendingxdone");
    for surface in [&alpha, &other] {
        let layout = await_capture(home, surface, "READ-READY");
        assert!(!layout.contains("pending") && !layout.contains("SAW:"));
    }

    let mut hello = paneflow_wire::link::LinkHello::new("cli", "old test client", "1");
    let old = paneflow_api::history::KEY_ACTIONS_REVISION - 1;
    hello.history = paneflow_api::history::History::new(old, old, Vec::new()).unwrap();
    let endpoint = server.endpoint();
    let (link, _events) =
        paneflow_wire::link::Link::open_with_channel(endpoint.as_path(), hello).unwrap();
    let request = json!({"surface_id":beta.parse::<u64>().unwrap()}).to_string();
    let described = result(
        home,
        &["api", "call", "surface.describe", "--args", &request],
    );
    let session = described["surface"]["session"].as_str().unwrap();
    let pressed = link
        .call(
            "surface.send_keystroke",
            json!({"session":session,"keystroke":"p"}),
            Duration::from_secs(10),
        )
        .unwrap();
    assert_eq!(link.revision(), Some(old));
    let released = link.call(
        "surface.send_keystroke",
        json!({"session":session,"keystroke":"p","action":"release"}),
        Duration::from_secs(10),
    );
    assert!(released.is_err(), "{released:?}");
    assert_eq!(pressed["sent"], true);
    result(
        home,
        &[
            "block",
            "send",
            "--block",
            &beta,
            "--session",
            "beta",
            "--window",
            "shared",
            "--submit",
            "revious",
        ],
    );
    await_capture(home, &beta, "SAW:previous");
}

#[cfg(unix)]
#[test]
fn send_key_transmits_distinct_press_repeat_and_release_to_a_terminal_reporting_events() {
    let profile = configured_home(json!({}));
    let home = profile.path();
    let _server = InProcessServer::start(home);
    result(home, &["new", "--name", "keyboard"]);
    result(
        home,
        &["window", "new", "keys", "--session", "keyboard", "--json"],
    );
    let argv = [
        "/bin/sh",
        "-c",
        "stty raw -echo; printf '\\033[>3uKEYS-READY\\r\\n'; od -An -v -tx1 -N25 | tr '\\n' ' '; printf '\\r\\nKEYS-DONE\\r\\n'; exec sleep 120",
    ];
    let surface = terminal(home, "keyboard", "keys", &argv);
    await_capture(home, &surface, "KEYS-READY");
    for action in ["press", "repeat", "release"] {
        let sent = result(
            home,
            &[
                "send-key",
                "--block",
                &surface,
                "--action",
                action,
                "ctrl-space",
            ],
        );
        assert_eq!(sent["sent"], true, "{action}: {sent}");
    }
    let captured = await_capture(home, &surface, "KEYS-DONE");
    let (_, bytes) = captured.split_once("KEYS-READY").unwrap();
    let (bytes, _) = bytes.split_once("KEYS-DONE").unwrap();
    let bytes = bytes
        .split_whitespace()
        .map(|hex| u8::from_str_radix(hex, 16).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(bytes, b"\x1b[32;5u\x1b[32;5:2u\x1b[32;5:3u");
}
