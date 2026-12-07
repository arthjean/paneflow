#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use common::{FixtureServer, Harness, config, host_binary};
use paneflow_browser_client::{ClientEvent, INSTALL_COMMAND};
use paneflow_browser_proto::{CommandError, HOST_BINARY_NAME, PROTOCOL_VERSION};
use paneflow_browser_runtime::{
    MANIFEST_FILE_NAME, MANIFEST_SCHEMA, Placement, RuntimeManifest, Store,
};

fn unpacked(dir: &Path, version: &str, host: Option<&Path>) -> std::path::PathBuf {
    let root = dir.join(format!("unpacked-{version}"));
    std::fs::create_dir_all(&root).unwrap();
    let manifest = RuntimeManifest {
        schema: MANIFEST_SCHEMA,
        runtime_version: version.to_string(),
        target: paneflow_browser_runtime::CURRENT_TARGET.to_string(),
        cef_version: "156.0.31+ge603d97+chromium-156.0.8078.100".to_string(),
        chromium_version: "156.0.8078.100".to_string(),
        cef_archive_sha256: "a6c3452c47f344f9f125c71dfc9d8965149bac7c8df1e23ffd80442a28ce1b62"
            .to_string(),
        protocol_versions: vec![PROTOCOL_VERSION],
        host_binary: HOST_BINARY_NAME.to_string(),
    };
    std::fs::write(
        root.join(MANIFEST_FILE_NAME),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let binary = root.join(paneflow_browser_runtime::host_executable_path(
        HOST_BINARY_NAME,
    ));
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    match host {
        Some(source) => install_host(source, &root, &binary),
        None => {
            std::fs::write(
                &binary,
                "#!/bin/sh\necho 'this runtime is broken' >&2\nexit 3\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            #[cfg(windows)]
            std::fs::write(binary.with_extension("dll"), b"this runtime is broken").unwrap();
        }
    }
    root
}

#[cfg(target_os = "macos")]
fn install_host(source: &Path, root: &Path, _binary: &Path) {
    let bundle = source.ancestors().nth(3).unwrap();
    let status = std::process::Command::new("ditto")
        .arg(bundle)
        .arg(root.join(bundle.file_name().unwrap()))
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(windows)]
fn install_host(source: &Path, root: &Path, _binary: &Path) {
    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == ".lock" {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &to.join(&name));
            } else {
                std::fs::copy(entry.path(), to.join(&name)).unwrap();
            }
        }
    }
    copy_dir(source.parent().unwrap(), root);
}

#[cfg(target_os = "linux")]
fn install_host(source: &Path, _root: &Path, binary: &Path) {
    std::fs::copy(source, binary).unwrap();
}

fn runtime_harness(working: bool) -> (Harness, Store, tempfile::TempDir) {
    let scratch = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::for_home(home.path(), HOST_BINARY_NAME);
    assert_eq!(
        store
            .add_version(
                &unpacked(scratch.path(), "1.0.0", Some(&host_binary())),
                PROTOCOL_VERSION
            )
            .unwrap(),
        Placement::Current
    );
    let staged_host = working.then(host_binary);
    assert_eq!(
        store
            .add_version(
                &unpacked(scratch.path(), "1.1.0", staged_host.as_deref()),
                PROTOCOL_VERSION
            )
            .unwrap(),
        Placement::Staged
    );
    let mut config = config(home.path());
    config.runtime = Some(store.clone());
    (Harness::with_config(home, config), store, scratch)
}

#[test]
fn a_staged_runtime_that_fails_its_handshake_rolls_back_and_the_previous_one_serves_the_tab() {
    let server = FixtureServer::start();
    let (mut harness, store, _scratch) = runtime_harness(false);

    let tab = harness.open("workspace-a", &server.url("/app.html"));
    assert_eq!(harness.wait_loaded(tab, "/app.html"), 200);

    let rolled_back: Vec<ClientEvent> = std::iter::from_fn(|| harness.events.try_recv().ok())
        .chain(harness.seen.drain(..))
        .filter(|event| matches!(event, ClientEvent::RuntimeRolledBack { .. }))
        .collect();
    assert_eq!(rolled_back.len(), 1, "the failure is reported once");
    let ClientEvent::RuntimeRolledBack {
        version,
        restored,
        reason,
    } = &rolled_back[0]
    else {
        unreachable!()
    };
    assert_eq!(version, "1.1.0");
    assert_eq!(restored.as_deref(), Some("1.0.0"));
    #[cfg(unix)]
    assert!(reason.contains("this runtime is broken"), "{reason}");
    #[cfg(windows)]
    assert!(
        reason.contains(&format!(
            "1.1.0{}paneflow-browser-host.exe",
            std::path::MAIN_SEPARATOR
        )),
        "{reason}"
    );

    let state = store.state();
    assert_eq!(state.current.as_deref(), Some("1.0.0"));
    assert_eq!(state.rejected, ["1.1.0"]);
    assert!(!state.trial);
    assert!(!store.version_dir("1.1.0").exists());
    assert_eq!(
        harness.client.host_info().unwrap().runtime.as_deref(),
        Some("1.0.0")
    );
    harness.shutdown();
}

#[test]
fn a_staged_runtime_that_completes_its_handshake_replaces_the_previous_one() {
    let server = FixtureServer::start();
    let (mut harness, store, _scratch) = runtime_harness(true);

    let tab = harness.open("workspace-a", &server.url("/app.html"));
    assert_eq!(harness.wait_loaded(tab, "/app.html"), 200);

    let state = store.state();
    assert_eq!(state.current.as_deref(), Some("1.1.0"));
    assert_eq!(state.previous, None);
    assert!(!state.trial);
    assert!(!store.version_dir("1.0.0").exists());
    assert_eq!(
        harness.client.host_info().unwrap().runtime.as_deref(),
        Some("1.1.0")
    );
    harness.shutdown();
}

#[test]
fn no_installed_runtime_names_the_install_command() {
    let home = tempfile::tempdir().unwrap();
    let mut config = config(home.path());
    config.runtime = Some(Store::for_home(home.path(), HOST_BINARY_NAME));
    let mut harness = Harness::with_config(home, config);
    let (_tab, ticket) = harness
        .client
        .open_tab(Harness::profile("workspace-a"), "http://127.0.0.1:1/");
    let Err(CommandError::HostUnavailable { reason }) = ticket.wait(common::DEADLINE) else {
        panic!("no runtime starts no host");
    };
    assert!(reason.contains(INSTALL_COMMAND), "{reason}");
    assert!(reason.contains("not installed"), "{reason}");
    assert_eq!(harness.client.host_pid(), None);
    assert!(!harness.client.installed());
    harness.wait_for("the start failure", |event| {
        matches!(event, ClientEvent::HostFailed { .. })
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_packaged_runtime_that_fails_its_handshake_rolls_back_to_the_previous_package() {
    let server = FixtureServer::start();
    let scratch = tempfile::tempdir().unwrap();
    let packages = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::system(home.path(), packages.path().to_path_buf(), HOST_BINARY_NAME);
    std::fs::rename(
        unpacked(scratch.path(), "1.0.0", Some(&host_binary())),
        packages.path().join("1.0.0"),
    )
    .unwrap();
    let first = store.prepare_launch(PROTOCOL_VERSION).unwrap();
    store.confirm(&first).unwrap();
    std::fs::rename(
        unpacked(scratch.path(), "1.1.0", None),
        packages.path().join("1.1.0"),
    )
    .unwrap();
    let mut config = config(home.path());
    config.runtime = Some(store.clone());
    let mut harness = Harness::with_config(home, config);

    let tab = harness.open("workspace-a", &server.url("/app.html"));
    assert_eq!(harness.wait_loaded(tab, "/app.html"), 200);

    let rolled_back: Vec<ClientEvent> = std::iter::from_fn(|| harness.events.try_recv().ok())
        .chain(harness.seen.drain(..))
        .filter(|event| matches!(event, ClientEvent::RuntimeRolledBack { .. }))
        .collect();
    assert_eq!(rolled_back.len(), 1, "the failure is reported once");
    let state = store.state();
    assert_eq!(state.current.as_deref(), Some("1.0.0"));
    assert_eq!(state.rejected, ["1.1.0"]);
    assert!(!state.trial);
    assert!(
        packages.path().join("1.1.0").is_dir(),
        "the window never removes a packaged version"
    );
    let info = harness.client.host_info().unwrap();
    assert_eq!(info.runtime.as_deref(), Some("1.0.0"));
    let exe = std::fs::read_link(format!("/proc/{}/exe", info.pid)).unwrap();
    assert!(
        exe.starts_with(packages.path().join("1.0.0")),
        "{}",
        exe.display()
    );
    harness.shutdown();
}
