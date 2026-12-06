#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

#[cfg(target_os = "linux")]
use std::ffi::OsString;

#[cfg(target_os = "linux")]
use common::config;
use common::{FixtureServer, Harness, command_line};
#[cfg(target_os = "linux")]
use paneflow_browser_client::ClientEvent;
use paneflow_browser_client::{descendants, sandbox_report};
#[cfg(target_os = "linux")]
use paneflow_browser_proto::CommandError;

const SANDBOX_OFF_SWITCHES: [&str; 5] = [
    "--no-sandbox",
    "--disable-setuid-sandbox",
    "--disable-namespace-sandbox",
    "--disable-seccomp-filter-sandbox",
    "--disable-gpu-sandbox",
];

#[test]
fn every_renderer_is_sandboxed_and_no_process_carries_a_sandbox_off_switch() {
    let server = FixtureServer::start();
    let mut harness = Harness::new();
    let app = harness.open("workspace-a", &server.url("/app.html"));
    let form = harness.open("workspace-b", &server.url("/form.html"));
    assert_eq!(harness.wait_loaded(app, "/app.html"), 200);
    assert_eq!(harness.wait_loaded(form, "/form.html"), 200);
    let host = harness.host_pid();
    assert!(harness.client.host_info().unwrap().sandbox);

    let report = sandbox_report(host).unwrap();
    assert!(report.renderers >= 2, "{report:?}");
    assert!(report.all_sandboxed(), "{}", report.describe());

    let tree: Vec<u32> = std::iter::once(host).chain(descendants(host)).collect();
    assert!(tree.len() > 2, "{tree:?}");
    for pid in tree {
        let line = command_line(pid);
        for switch in SANDBOX_OFF_SWITCHES {
            assert!(
                !line.split(' ').any(|argument| argument == switch),
                "process {pid} carries {switch}: {line}"
            );
        }
    }
    harness.shutdown();
}

#[cfg(target_os = "linux")]
#[test]
fn a_system_without_the_sandbox_refuses_to_start_the_engine_and_names_the_remedy() {
    let home = tempfile::tempdir().unwrap();
    let mut config = config(home.path());
    config.window_environment.push((
        OsString::from("PANEFLOW_BROWSER_SANDBOX_PROBE"),
        OsString::from("fail"),
    ));
    let mut harness = Harness::with_config(home, config);

    let (tab, ticket) = harness
        .client
        .open_tab(Harness::profile("workspace-a"), "http://127.0.0.1:1/");
    let Err(CommandError::HostUnavailable { reason }) = ticket.wait(common::DEADLINE) else {
        panic!("the engine must not start without its sandbox");
    };
    assert!(reason.contains("Chromium sandbox cannot start"), "{reason}");
    assert!(reason.contains("AppArmor"), "{reason}");
    assert!(reason.contains("paneflow-browser-runtime"), "{reason}");
    assert_eq!(
        reason.matches("Chromium sandbox cannot start").count(),
        1,
        "the tab shows the host's refusal once, without the exit status or the stderr echo: {reason}"
    );
    assert!(!reason.contains("signal"), "{reason}");
    assert_eq!(harness.client.host_pid(), None);
    let failed = harness.wait_for("the start failure", |event| {
        matches!(event, ClientEvent::HostFailed { .. })
    });
    assert_eq!(
        failed,
        ClientEvent::HostFailed {
            reason: reason.clone()
        }
    );
    assert!(matches!(
        harness.client.tab_status(tab),
        Some(paneflow_browser_client::TabStatus::Failed { reason: shown }) if shown == reason
    ));
}
