use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use interprocess::local_socket::{GenericFilePath, ListenerOptions, Stream, prelude::*};
use paneflow_host::{HostClient, protocol::ClientHello};
use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::server_adoption::{RunningCli, Suspended};
use crate::support::ServerProcess;

fn cli(home: &Path, args: &[&str]) -> String {
    let result = command(home, args)
        .env_remove(paneflow_home::SERVER_ENV)
        .output()
        .expect("the CLI starts");
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).expect("UTF-8 completion output")
}

fn suggest(home: &Path, words: &[&str]) -> Vec<String> {
    let mut args = vec!["__complete", "--"];
    args.extend(words);
    cli(home, &args).lines().map(str::to_owned).collect()
}

#[test]
fn static_completion_works_without_starting_or_creating_a_home() {
    let fixtures = tempfile::tempdir().unwrap();
    let home = fixtures.path().join("absent");
    assert_eq!(suggest(&home, &["cap"]), ["capture"]);
    assert!(suggest(&home, &["block", ""]).contains(&"capture".to_owned()));
    assert_eq!(suggest(&home, &["capture", "--for"]), ["--format"]);
    assert_eq!(suggest(&home, &["capture", "--format", "h"]), ["html"]);
    assert_eq!(suggest(&home, &["run", "--split=b"]), ["--split=below"]);
    assert!(suggest(&home, &["run", "--session", ""]).is_empty());
    assert!(suggest(&home, &["capture", "missing"]).is_empty());
    assert!(cli(&home, &["completion"]).contains("bash"));
    assert!(!home.exists(), "completing created the state home");

    for (shell, hook) in [
        ("bash", "complete -F"),
        ("zsh", "compdef"),
        ("fish", "complete -c"),
        ("powershell", "Register-ArgumentCompleter"),
        ("nu", "completions.external.completer"),
    ] {
        let script = cli(&home, &["completion", shell]);
        assert!(
            script.contains(hook) && script.contains("__complete"),
            "{script}"
        );
    }
    assert!(
        !home.exists(),
        "generating completion files created the state home"
    );
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let result = HostClient::connect_within(
        &endpoint,
        &ClientHello::local("completion-no-host-test"),
        std::time::Duration::from_secs(2),
    );
    assert!(result.is_err_and(|error| error.is_endpoint_absent()));
}

#[test]
fn completion_reads_live_workspace_tab_and_surface_names_in_scope() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let create = |workspace: &str, tab: &str, surface: &str| {
        let view: Value =
            serde_json::from_str(&cli(home.path(), &["new", "--name", workspace])).unwrap();
        let tab_id = &view["tabs"][0]["tab_id"];
        let surface_id = &view["tabs"][0]["panes"][0]["surface"]["surface_id"];
        let ops = json!({"ops":[{"op":"rename_tab","tab":tab_id,"name":tab},
            {"op":"rename_surface","surface":surface_id,"name":surface}]})
        .to_string();
        cli(
            home.path(),
            &["api", "call", "layout.apply", "--args", &ops],
        );
    };
    create("Workspace Alpha", "Window Alpha", "Block Alpha");
    create("Workspace Beta", "Window Beta", "Block Beta");
    assert_eq!(
        suggest(home.path(), &["run", "--session", "Workspace B"]),
        ["Workspace Beta"]
    );
    assert_eq!(
        suggest(
            home.path(),
            &["run", "--session=Workspace Alpha", "--window", "Window"]
        ),
        ["Window Alpha"]
    );
    assert_eq!(
        suggest(
            home.path(),
            &[
                "block",
                "capture",
                "-s",
                "Workspace Beta",
                "-w",
                "Window Beta",
                "-b",
                "Block"
            ]
        ),
        ["Block Beta"]
    );
    assert_eq!(
        suggest(home.path(), &["select", "Workspace A"]),
        ["Workspace Alpha"]
    );
    server.stop();
    assert!(suggest(home.path(), &["run", "--session", "Workspace"]).is_empty());
    assert!(suggest(home.path(), &["run", "--wa"]).contains(&"--wait".to_owned()));
}

#[test]
fn completion_waits_for_a_slow_server_and_gives_up_on_one_that_never_answers() {
    const HELD_UP: std::time::Duration = std::time::Duration::from_secs(1);
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    cli(home.path(), &["new", "--name", "Workspace Alpha"]);
    let pid = paneflow_host::bootstrap::read_instance_record(home.path())
        .expect("a server runs")
        .pid;
    let words = ["__complete", "--", "select", "Workspace A"];

    let held_up = Suspended::process(u64::from(pid));
    let mut waiting = RunningCli::start(home.path(), &words);
    waiting.run_for(HELD_UP);
    drop(held_up);
    let offered = waiting.finish();
    assert!(offered.status.success(), "{offered:?}");
    assert_eq!(
        String::from_utf8_lossy(&offered.stdout).trim_end(),
        "Workspace Alpha"
    );

    let hung = Suspended::process(u64::from(pid));
    assert!(suggest(home.path(), &words[2..]).is_empty());
    drop(hung);
    server.stop();
}

#[derive(Default)]
struct Relay {
    hold_ms: AtomicU64,
    answers: AtomicU64,
}

fn relay_that_holds_each_answer(home: &Path, server: &Path) -> Arc<Relay> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    if cfg!(unix) {
        std::fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
    }
    let listener = ListenerOptions::new()
        .name(endpoint.to_fs_name::<GenericFilePath>().unwrap())
        .create_sync()
        .unwrap();
    let server = paneflow_home::host_endpoint_path(server);
    let relay = Arc::new(Relay::default());
    let running = Arc::clone(&relay);
    std::thread::spawn(move || {
        for client in listener.incoming().map_while(Result::ok) {
            let name = server.as_path().to_fs_name::<GenericFilePath>().unwrap();
            let (mut answers, mut asks) = Stream::connect(name).unwrap().split();
            let (mut asked, mut answered) = client.split();
            std::thread::spawn(move || std::io::copy(&mut asked, &mut asks));
            let relay = Arc::clone(&running);
            std::thread::spawn(move || {
                let mut answer = vec![0; 1 << 16];
                while let Ok(count @ 1..) = answers.read(&mut answer) {
                    std::thread::sleep(Duration::from_millis(relay.hold_ms.load(Ordering::SeqCst)));
                    if answered.write_all(&answer[..count]).is_err() {
                        break;
                    }
                    relay.answers.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
    });
    relay
}

#[test]
fn completion_gives_up_on_a_server_whose_answers_together_take_too_long() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    cli(home.path(), &["new", "--name", "Workspace Alpha"]);
    let relayed = configured_home(json!({}));
    let relay = relay_that_holds_each_answer(relayed.path(), home.path());
    let words = ["select", "Workspace A"];

    assert_eq!(suggest(relayed.path(), &words), ["Workspace Alpha"]);
    relay.hold_ms.store(4_500, Ordering::SeqCst);
    relay.answers.store(0, Ordering::SeqCst);
    assert!(suggest(relayed.path(), &words).is_empty());
    let waited_for = relay.answers.load(Ordering::SeqCst);
    assert!(waited_for < 3, "it waited for {waited_for} answers");
    server.stop();
}
