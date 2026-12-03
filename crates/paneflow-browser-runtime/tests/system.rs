#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use common::{HOST, manifest};
use paneflow_browser_runtime::{
    Launch, RuntimeSource, RuntimeStatus, STATE_FILE_NAME, Store, StoreState,
};

const PROTOCOL: u32 = 10;

struct System {
    home: tempfile::TempDir,
    packages: tempfile::TempDir,
    store: Store,
}

impl System {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let store = Store::system(home.path(), packages.path().to_path_buf(), HOST);
        Self {
            home,
            packages,
            store,
        }
    }

    fn install(&self, version: &str, protocols: &[u32]) -> PathBuf {
        let dir = self.packages.path().join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::to_vec(&manifest(version, protocols)).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join(HOST), b"#!/bin/sh\n").unwrap();
        dir
    }

    fn remove(&self, version: &str) {
        std::fs::remove_dir_all(self.packages.path().join(version)).unwrap();
    }

    fn recorded(&self) -> StoreState {
        serde_json::from_slice(
            &std::fs::read(
                self.home
                    .path()
                    .join("browser/runtime")
                    .join(STATE_FILE_NAME),
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn launch(&self) -> Launch {
        self.store.prepare_launch(PROTOCOL).unwrap()
    }

    fn system_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        walk(self.packages.path(), &mut files);
        files.sort();
        files
    }
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files);
        }
        files.push(path);
    }
}

#[test]
fn the_window_starts_the_host_from_the_system_location_and_records_its_choice_in_the_home() {
    let system = System::new();
    system.install("0.1.0", &[PROTOCOL]);
    let before = system.system_files();

    assert_eq!(system.store.source(), RuntimeSource::System);
    let RuntimeStatus::Installed(runtime) = system.store.status(PROTOCOL) else {
        panic!("a packaged runtime is installed");
    };
    assert_eq!(runtime.version, "0.1.0");
    assert_eq!(
        runtime.binary,
        system.packages.path().join("0.1.0").join(HOST)
    );

    let launch = system.launch();
    assert_eq!(
        launch.binary,
        system.packages.path().join("0.1.0").join(HOST)
    );
    assert!(!launch.trial);
    assert_eq!(system.recorded().current.as_deref(), Some("0.1.0"));
    assert_eq!(
        system.system_files(),
        before,
        "the window never writes under the system location"
    );
}

#[test]
fn a_newer_packaged_version_runs_as_a_trial_and_the_previous_one_is_kept() {
    let system = System::new();
    system.install("0.1.0", &[PROTOCOL]);
    let first = system.launch();
    system.store.confirm(&first).unwrap();

    system.install("0.2.0", &[PROTOCOL]);
    let trial = system.launch();
    assert_eq!(trial.version, "0.2.0");
    assert!(trial.trial);
    let state = system.recorded();
    assert_eq!(state.current.as_deref(), Some("0.2.0"));
    assert_eq!(state.previous.as_deref(), Some("0.1.0"));
    assert!(state.trial);

    system.store.confirm(&trial).unwrap();
    let state = system.recorded();
    assert_eq!(state.current.as_deref(), Some("0.2.0"));
    assert_eq!(state.previous, None);
    assert!(!state.trial);
    assert!(
        system.packages.path().join("0.1.0").is_dir(),
        "the package manager, not the window, removes a replaced version"
    );
}

#[test]
fn a_packaged_trial_that_fails_its_handshake_rolls_back_and_is_rejected_for_this_user() {
    let system = System::new();
    system.install("0.1.0", &[PROTOCOL]);
    system.store.confirm(&system.launch()).unwrap();
    system.install("0.2.0", &[PROTOCOL]);
    let trial = system.launch();
    assert!(trial.trial);

    let restored = system.store.roll_back(&trial, PROTOCOL).unwrap().unwrap();
    assert_eq!(restored.version, "0.1.0");
    assert_eq!(
        restored.binary,
        system.packages.path().join("0.1.0").join(HOST)
    );
    let state = system.recorded();
    assert_eq!(state.current.as_deref(), Some("0.1.0"));
    assert_eq!(state.rejected, vec!["0.2.0".to_string()]);
    assert!(system.packages.path().join("0.2.0").is_dir());

    let next = system.launch();
    assert_eq!(next.version, "0.1.0");
    assert!(!next.trial, "a rejected version is never tried again");
}

#[test]
fn a_packaged_version_that_does_not_speak_the_protocol_is_not_started_and_the_status_says_why() {
    let system = System::new();
    system.install("0.3.0", &[PROTOCOL + 1]);
    let status = system.store.status(PROTOCOL);
    assert!(
        matches!(&status, RuntimeStatus::Incompatible { version, .. } if version == "0.3.0"),
        "{status:?}"
    );
    assert!(status.describe(PROTOCOL).contains("needs an update"));
    assert!(system.store.prepare_launch(PROTOCOL).is_err());

    system.install("0.2.0", &[PROTOCOL]);
    assert_eq!(system.launch().version, "0.2.0");
}

#[test]
fn an_incomplete_packaged_version_is_not_started_and_the_status_says_why() {
    let system = System::new();
    let dir = system.install("0.2.0", &[PROTOCOL]);
    std::fs::remove_file(dir.join(HOST)).unwrap();
    let status = system.store.status(PROTOCOL);
    let RuntimeStatus::Broken { version, reason } = &status else {
        panic!("{status:?}");
    };
    assert_eq!(version, "0.2.0");
    assert!(reason.contains("is missing"), "{reason}");
    assert!(system.store.prepare_launch(PROTOCOL).is_err());

    let other = system.install("0.1.0", &[PROTOCOL]);
    std::fs::remove_file(other.join("runtime.json")).unwrap();
    assert!(system.store.prepare_launch(PROTOCOL).is_err());
}

#[test]
fn a_removed_package_is_forgotten_and_the_trial_falls_back_to_the_previous_version() {
    let system = System::new();
    system.install("0.1.0", &[PROTOCOL]);
    system.store.confirm(&system.launch()).unwrap();
    system.install("0.2.0", &[PROTOCOL]);
    assert!(system.launch().trial);

    system.remove("0.2.0");
    let launch = system.launch();
    assert_eq!(launch.version, "0.1.0");
    assert!(!launch.trial);

    system.remove("0.1.0");
    assert_eq!(system.store.status(PROTOCOL), RuntimeStatus::Missing);
}

#[test]
fn the_system_store_refuses_to_unpack_a_download() {
    let system = System::new();
    let unpacked = tempfile::tempdir().unwrap();
    std::fs::write(
        unpacked.path().join("runtime.json"),
        serde_json::to_vec(&manifest("0.4.0", &[PROTOCOL])).unwrap(),
    )
    .unwrap();
    let error = system
        .store
        .add_version(unpacked.path(), PROTOCOL)
        .unwrap_err();
    assert!(error.to_string().contains("package manager"), "{error}");
    assert!(system.system_files().is_empty());
}

#[test]
fn the_home_store_is_unchanged_by_packaged_versions() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::for_home(home.path(), HOST);
    assert_eq!(store.source(), RuntimeSource::Home);
    assert_eq!(store.source().as_str(), "home");
    assert_eq!(RuntimeSource::System.as_str(), "system");
    assert_eq!(
        store.versions_dir(),
        home.path().join("browser/runtime/versions")
    );
    assert_eq!(store.status(PROTOCOL), RuntimeStatus::Missing);
}
