#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use common::{FixtureServer, Harness, config};
use paneflow_browser_client::sandbox_report;
use paneflow_browser_proto::{HOST_BINARY_NAME, PROTOCOL_VERSION};
use paneflow_browser_runtime::{CURRENT_TARGET, Placement, Store, unpack};

const ARCHIVE_ENV: &str = "PANEFLOW_RUNTIME_ARCHIVE";
const VERSION_ENV: &str = "PANEFLOW_RUNTIME_VERSION";
const STORE_HOME_ENV: &str = "PANEFLOW_RUNTIME_STORE_HOME";

#[test]
fn a_built_runtime_archive_unpacks_into_the_store_and_its_host_serves_a_sandboxed_page() {
    let (Some(archive), Some(version)) = (
        std::env::var_os(ARCHIVE_ENV),
        std::env::var(VERSION_ENV).ok(),
    ) else {
        eprintln!(
            "{ARCHIVE_ENV} and {VERSION_ENV} name no archive; the runtime workflow sets them"
        );
        return;
    };
    let server = FixtureServer::start();
    let home = tempfile::tempdir().unwrap();
    let store_home =
        std::env::var_os(STORE_HOME_ENV).map_or_else(|| home.path().to_path_buf(), PathBuf::from);
    let store = Store::for_home(&store_home, HOST_BINARY_NAME);
    let staging = store.new_staging_dir().unwrap();
    let unpacked = unpack(
        std::path::Path::new(&archive),
        &staging,
        &version,
        CURRENT_TARGET,
        HOST_BINARY_NAME,
    )
    .unwrap();
    assert!(unpacked.manifest.speaks(PROTOCOL_VERSION));
    for license in [
        "LICENSE",
        "CREDITS.html",
        "CEF-LICENSE.txt",
        "THIRD_PARTY_NOTICES.md",
    ] {
        assert!(
            unpacked.dir.join("licenses").join(license).is_file(),
            "{license}"
        );
    }
    assert_eq!(
        store.add_version(&unpacked.dir, PROTOCOL_VERSION).unwrap(),
        Placement::Current
    );

    let mut config = config(home.path());
    config.runtime = Some(store.clone());
    let mut harness = Harness::with_config(home, config);
    let tab = harness.open("workspace-a", &server.url("/app.html"));
    assert_eq!(harness.wait_loaded(tab, "/app.html"), 200);

    let info = harness.client.host_info().unwrap();
    assert_eq!(info.runtime.as_deref(), Some(version.as_str()));
    let exe = std::fs::read_link(format!("/proc/{}/exe", info.pid)).unwrap();
    assert!(
        exe.starts_with(store.version_dir(&version)),
        "{}",
        exe.display()
    );
    let report = sandbox_report(info.pid).unwrap();
    assert!(
        report.renderers >= 1 && report.all_sandboxed(),
        "{}",
        report.describe()
    );
    harness.shutdown();
}
