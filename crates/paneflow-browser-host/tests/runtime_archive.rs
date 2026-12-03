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
const SYSTEM_DIR_ENV: &str = "PANEFLOW_RUNTIME_SYSTEM_DIR";
const FORBIDDEN_LIBRARY_ENV: &str = "PANEFLOW_RUNTIME_FORBIDDEN_LIBRARY";
const AT_SECURE: u64 = 23;

fn descendants(root: u32) -> Vec<u32> {
    let parents: Vec<(u32, u32)> = std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let after = stat.rsplit_once(')')?.1;
            let parent = after.split_whitespace().nth(1)?.parse().ok()?;
            Some((pid, parent))
        })
        .collect();
    let mut tree = vec![root];
    let mut index = 0;
    while index < tree.len() {
        let parent = tree[index];
        tree.extend(
            parents
                .iter()
                .filter(|(_, of)| *of == parent)
                .map(|(pid, _)| *pid),
        );
        index += 1;
    }
    tree
}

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
    let store = match std::env::var_os(SYSTEM_DIR_ENV) {
        Some(system) => {
            let store = Store::system(&store_home, PathBuf::from(system), HOST_BINARY_NAME);
            assert_eq!(store.installed_versions(), std::slice::from_ref(&version));
            store
        }
        None => {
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
            assert_eq!(
                store.add_version(&unpacked.dir, PROTOCOL_VERSION).unwrap(),
                Placement::Current
            );
            store
        }
    };
    for license in [
        "LICENSE",
        "CREDITS.html",
        "CEF-LICENSE.txt",
        "THIRD_PARTY_NOTICES.md",
    ] {
        assert!(
            store
                .version_dir(&version)
                .join("licenses")
                .join(license)
                .is_file(),
            "{license}"
        );
    }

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
    let tree = descendants(info.pid);
    for pid in &tree {
        let label =
            std::fs::read_to_string(format!("/proc/{pid}/attr/current")).unwrap_or_default();
        eprintln!("process {pid}: {}", label.trim_end_matches(['\n', '\0']));
    }
    if let Some(library) = std::env::var_os(FORBIDDEN_LIBRARY_ENV) {
        let library = library.to_string_lossy().into_owned();
        let auxv = std::fs::read(format!("/proc/{}/auxv", info.pid)).unwrap();
        let (pairs, _) = auxv.as_chunks::<16>();
        let secure = pairs
            .iter()
            .map(|pair| {
                let (key, value) = pair.split_at(8);
                (
                    u64::from_ne_bytes(key.try_into().unwrap()),
                    u64::from_ne_bytes(value.try_into().unwrap()),
                )
            })
            .find(|(key, _)| *key == AT_SECURE)
            .map(|(_, value)| value);
        eprintln!("host {}: AT_SECURE={secure:?}", info.pid);
        let mut checked = 0;
        for pid in &tree {
            let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else {
                assert!(
                    !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                    "the maps of process {pid} of the host cannot be read"
                );
                continue;
            };
            assert!(!maps.is_empty(), "process {pid} has no readable mapping");
            assert!(
                !maps.contains(&library),
                "process {pid} of the host maps {library}"
            );
            if *pid != info.pid {
                let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
                assert!(
                    !environ.split(|byte| *byte == 0).any(|entry| {
                        entry.starts_with(b"LD_PRELOAD=") || entry.starts_with(b"LD_LIBRARY_PATH=")
                    }),
                    "child {pid} of the host was started with a loader variable"
                );
            }
            checked += 1;
        }
        assert!(
            checked >= 2,
            "only {checked} processes of the host were read"
        );
        eprintln!("{checked} processes of the host checked: none maps {library}");
    }
    let report = sandbox_report(info.pid).unwrap();
    assert!(
        report.renderers >= 1 && report.all_sandboxed(),
        "{}",
        report.describe()
    );
    harness.shutdown();
}
