#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use common::{Entry, FEED, HOST, Keys, MemoryFetch, TARGET, archive, archive_of, publish};
use paneflow_browser_runtime::{
    InstallError, Installer, MinisignOnly, Placement, PlatformTrust, RuntimeManifest,
    RuntimeStatus, STATE_FILE_NAME, Store, UpdateOutcome, archive_stem, discover,
};

const PROTOCOL: u32 = 10;

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    fetch: MemoryFetch,
    keys: Keys,
    releases: Vec<serde_json::Value>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::for_home(dir.path(), HOST);
        Self {
            _dir: dir,
            store,
            fetch: MemoryFetch::default(),
            keys: Keys::new(),
            releases: Vec::new(),
        }
    }

    fn publish(&mut self, version: &str, protocols: &[u32]) -> common::Published {
        let bytes = archive(version, protocols);
        publish(
            &self.fetch,
            &self.keys,
            &mut self.releases,
            version,
            protocols,
            bytes,
        )
    }

    fn installer(&self) -> Installer<'_> {
        Installer {
            fetch: &self.fetch,
            keys: std::slice::from_ref(&self.keys.public),
            store: &self.store,
            protocol: PROTOCOL,
            trust: &MinisignOnly,
        }
    }

    fn offer(&self) -> paneflow_browser_runtime::Offer {
        discover(
            &self.fetch,
            FEED,
            std::slice::from_ref(&self.keys.public),
            PROTOCOL,
            TARGET,
            &[],
        )
        .unwrap()
        .offer
        .expect("an offer")
    }

    fn install(&self) -> Result<Placement, InstallError> {
        let offer = self.offer();
        self.installer()
            .install(&offer, &AtomicBool::new(false), &mut |_| {})
    }

    fn versions(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.store.root().join("versions"))
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn leftovers(&self) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for name in ["downloads", "staging"] {
            if let Ok(entries) = std::fs::read_dir(self.store.root().join(name)) {
                found.extend(entries.map(|entry| entry.unwrap().path()));
            }
        }
        found
    }
}

#[test]
fn a_verified_archive_lands_in_a_versioned_directory_and_becomes_current() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    let offer = fixture.offer();
    assert_eq!(offer.version, "1.0.0");
    assert!(offer.source.contains("browser-runtime-v1.0.0"));

    let mut seen = Vec::new();
    let placement = fixture
        .installer()
        .install(&offer, &AtomicBool::new(false), &mut |progress| {
            seen.push(progress)
        })
        .unwrap();

    assert_eq!(placement, Placement::Current);
    assert_eq!(seen.last().unwrap().downloaded, offer.bytes);
    let RuntimeStatus::Installed(runtime) = fixture.store.status(PROTOCOL) else {
        panic!("the runtime is installed");
    };
    assert_eq!(runtime.version, "1.0.0");
    assert_eq!(runtime.dir, fixture.store.root().join("versions/1.0.0"));
    assert!(runtime.binary.is_file());
    assert_eq!(fixture.store.state().current.as_deref(), Some("1.0.0"));
    assert!(fixture.store.root().join(STATE_FILE_NAME).is_file());
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

#[test]
fn a_tampered_archive_is_refused_before_anything_is_unpacked() {
    let mut fixture = Fixture::new();
    let published = fixture.publish("1.0.0", &[PROTOCOL]);
    let mut tampered = published.archive.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    fixture.fetch.put(&published.archive_url, tampered);

    let error = fixture.install().unwrap_err();

    assert!(matches!(error, InstallError::Signature(_)), "{error}");
    assert_eq!(fixture.store.status(PROTOCOL), RuntimeStatus::Missing);
    assert!(fixture.versions().is_empty());
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

struct RefusingTrust;

impl PlatformTrust for RefusingTrust {
    fn check(
        &self,
        _runtime_dir: &std::path::Path,
        _manifest: &RuntimeManifest,
    ) -> Result<(), String> {
        Err("its code signature is not Paneflow's (team 228F9H5P95)".to_string())
    }
}

#[test]
fn an_archive_minisign_accepts_and_the_platform_check_refuses_places_nothing() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    let offer = fixture.offer();
    let installer = Installer {
        trust: &RefusingTrust,
        ..fixture.installer()
    };

    let error = installer
        .install(&offer, &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();

    assert!(matches!(error, InstallError::Untrusted(_)), "{error}");
    assert!(error.to_string().contains("228F9H5P95"), "{error}");
    assert!(
        fixture
            .fetch
            .fetched()
            .contains(&format!("{}.minisig", offer.archive_url))
    );
    assert_eq!(fixture.store.status(PROTOCOL), RuntimeStatus::Missing);
    assert!(fixture.versions().is_empty());
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

#[test]
fn an_archive_signed_by_another_key_is_refused() {
    let mut fixture = Fixture::new();
    let published = fixture.publish("1.0.0", &[PROTOCOL]);
    let stranger = Keys::new();
    fixture.fetch.put(
        &format!("{}.minisig", published.archive_url),
        stranger.sign(&published.archive).into_bytes(),
    );

    let error = fixture.install().unwrap_err();

    assert!(matches!(error, InstallError::Signature(_)), "{error}");
    assert!(fixture.versions().is_empty());
}

#[test]
fn a_build_without_a_release_key_installs_nothing() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    let offer = fixture.offer();
    let installer = Installer {
        keys: &[],
        ..fixture.installer()
    };
    let error = installer
        .install(&offer, &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, InstallError::Signature(_)), "{error}");
    assert!(
        !fixture.fetch.fetched().contains(&offer.archive_url),
        "nothing is downloaded without a key"
    );
}

#[test]
fn a_cancelled_download_leaves_no_partial_runtime() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    let offer = fixture.offer();
    let cancel = AtomicBool::new(false);

    let error = fixture
        .installer()
        .install(&offer, &cancel, &mut |_| {
            cancel.store(true, Ordering::SeqCst)
        })
        .unwrap_err();

    assert_eq!(error, InstallError::Cancelled);
    assert!(error.retryable());
    assert_eq!(fixture.store.status(PROTOCOL), RuntimeStatus::Missing);
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(fixture.install().is_ok(), "a retry installs");
}

#[test]
fn an_interrupted_download_is_retryable_and_uses_no_partial_runtime() {
    let mut fixture = Fixture::new();
    let published = fixture.publish("1.0.0", &[PROTOCOL]);
    fixture
        .fetch
        .truncate
        .lock()
        .unwrap()
        .insert(published.archive_url.clone(), published.archive.len() / 2);

    let error = fixture.install().unwrap_err();

    assert!(matches!(error, InstallError::Network(_)), "{error}");
    assert!(error.retryable());
    assert_eq!(fixture.store.status(PROTOCOL), RuntimeStatus::Missing);
    assert!(fixture.leftovers().is_empty());
}

#[test]
fn an_unreachable_network_is_retryable() {
    let mut fixture = Fixture::new();
    let published = fixture.publish("1.0.0", &[PROTOCOL]);
    let offer = fixture.offer();
    fixture
        .fetch
        .files
        .lock()
        .unwrap()
        .remove(&published.archive_url);
    let error = fixture
        .installer()
        .install(&offer, &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, InstallError::Network(_)), "{error}");
    assert!(error.retryable());
}

#[test]
fn an_archive_entry_outside_its_directory_is_refused() {
    let mut fixture = Fixture::new();
    let stem = archive_stem("1.0.0", TARGET);
    let hostile = archive_of(vec![
        Entry::File(
            format!("{stem}/runtime.json"),
            serde_json::to_vec(&common::manifest("1.0.0", &[PROTOCOL])).unwrap(),
        ),
        Entry::Raw(format!("{stem}/../../escaped"), b"owned".to_vec()),
    ]);
    publish(
        &fixture.fetch,
        &fixture.keys,
        &mut fixture.releases,
        "1.0.0",
        &[PROTOCOL],
        hostile,
    );

    let error = fixture.install().unwrap_err();

    assert!(matches!(error, InstallError::Archive(_)), "{error}");
    assert!(!fixture.store.root().join("escaped").exists());
    assert!(
        !fixture
            .store
            .root()
            .parent()
            .unwrap()
            .join("escaped")
            .exists()
    );
    assert!(fixture.versions().is_empty());
}

#[test]
fn a_newer_runtime_is_staged_while_the_current_one_keeps_running() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    fixture.install().unwrap();
    let running = fixture.store.prepare_launch(PROTOCOL).unwrap();
    assert!(!running.trial);
    fixture.publish("1.1.0", &[PROTOCOL]);

    let outcome = fixture.installer().check_for_update(FEED, TARGET);

    assert_eq!(outcome, UpdateOutcome::Staged("1.1.0".to_string()));
    let state = fixture.store.state();
    assert_eq!(state.current.as_deref(), Some("1.0.0"));
    assert_eq!(state.staged.as_deref(), Some("1.1.0"));
    assert!(running.binary.is_file(), "the running host's files stay");
    assert_eq!(fixture.versions(), ["1.0.0", "1.1.0"]);

    let next = fixture.store.prepare_launch(PROTOCOL).unwrap();
    assert_eq!(next.version, "1.1.0");
    assert!(next.trial);
    assert!(running.binary.is_file(), "the previous runtime is kept");
    fixture.store.confirm(&next).unwrap();
    let state = fixture.store.state();
    assert_eq!(state.current.as_deref(), Some("1.1.0"));
    assert_eq!(state.previous, None);
    assert!(!state.trial);
    assert_eq!(fixture.versions(), ["1.1.0"]);
}

#[test]
fn a_new_runtime_that_fails_its_handshake_rolls_back_to_the_previous_one() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    fixture.install().unwrap();
    fixture.publish("1.1.0", &[PROTOCOL]);
    assert_eq!(
        fixture.installer().check_for_update(FEED, TARGET),
        UpdateOutcome::Staged("1.1.0".to_string())
    );
    let trial = fixture.store.prepare_launch(PROTOCOL).unwrap();

    let restored = fixture.store.roll_back(&trial, PROTOCOL).unwrap().unwrap();

    assert_eq!(restored.version, "1.0.0");
    assert!(!restored.trial);
    assert!(restored.binary.is_file());
    let state = fixture.store.state();
    assert_eq!(state.current.as_deref(), Some("1.0.0"));
    assert_eq!(state.rejected, ["1.1.0"]);
    assert_eq!(fixture.versions(), ["1.0.0"]);
    assert_eq!(
        fixture.store.roll_back(&trial, PROTOCOL).unwrap(),
        None,
        "a second report of the same failure changes nothing"
    );
    let UpdateOutcome::UpToDate { skipped } = fixture.installer().check_for_update(FEED, TARGET)
    else {
        panic!("the rejected runtime is not staged again");
    };
    assert_eq!(skipped[0].version, "1.1.0");
}

#[test]
fn a_newer_runtime_that_does_not_speak_this_protocol_is_skipped() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    fixture.install().unwrap();
    fixture.publish("2.0.0", &[PROTOCOL + 1]);

    let UpdateOutcome::UpToDate { skipped } = fixture.installer().check_for_update(FEED, TARGET)
    else {
        panic!("an incompatible runtime is never staged");
    };

    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].version, "2.0.0");
    assert!(
        skipped[0].reason.contains("protocol"),
        "{}",
        skipped[0].reason
    );
    assert_eq!(fixture.store.state().staged, None);
    assert_eq!(fixture.versions(), ["1.0.0"]);
}

#[test]
fn an_application_that_needs_a_newer_protocol_sees_the_runtime_as_needing_an_update() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    fixture.install().unwrap();

    let status = fixture.store.status(PROTOCOL + 1);

    assert_eq!(
        status,
        RuntimeStatus::Incompatible {
            version: "1.0.0".to_string(),
            protocols: vec![PROTOCOL],
        }
    );
    assert!(status.describe(PROTOCOL + 1).contains("needs an update"));
    assert!(fixture.store.prepare_launch(PROTOCOL + 1).is_err());

    fixture.publish("2.0.0", &[PROTOCOL + 1]);
    let offer = discover(
        &fixture.fetch,
        FEED,
        std::slice::from_ref(&fixture.keys.public),
        PROTOCOL + 1,
        TARGET,
        &[],
    )
    .unwrap()
    .offer
    .unwrap();
    assert_eq!(offer.version, "2.0.0");
    let installer = Installer {
        protocol: PROTOCOL + 1,
        ..fixture.installer()
    };
    let placement = installer
        .install(&offer, &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(placement, Placement::Current);
    assert_eq!(fixture.versions(), ["2.0.0"]);
}

#[test]
fn a_failed_update_check_leaves_the_current_runtime_unchanged() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    fixture.install().unwrap();
    let published = fixture.publish("1.1.0", &[PROTOCOL]);
    fixture
        .fetch
        .truncate
        .lock()
        .unwrap()
        .insert(published.archive_url.clone(), 10);

    let outcome = fixture.installer().check_for_update(FEED, TARGET);
    assert!(matches!(outcome, UpdateOutcome::Failed(_)), "{outcome:?}");
    fixture.fetch.files.lock().unwrap().remove(FEED);
    let outcome = fixture.installer().check_for_update(FEED, TARGET);
    assert!(matches!(outcome, UpdateOutcome::Failed(_)), "{outcome:?}");

    let launch = fixture.store.prepare_launch(PROTOCOL).unwrap();
    assert_eq!(launch.version, "1.0.0");
    assert!(!launch.trial);
    assert_eq!(fixture.store.state().staged, None);
    assert_eq!(fixture.versions(), ["1.0.0"]);
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

#[test]
fn an_unsigned_release_index_is_never_offered() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    let stranger = Keys::new();
    let discovery = discover(
        &fixture.fetch,
        FEED,
        std::slice::from_ref(&stranger.public),
        PROTOCOL,
        TARGET,
        &[],
    )
    .unwrap();
    assert_eq!(discovery.offer, None);
    assert_eq!(discovery.skipped.len(), 1);
}

#[test]
fn reinstalling_the_same_version_over_a_broken_runtime_keeps_the_new_copy() {
    let fixture = {
        let mut fixture = Fixture::new();
        fixture.publish("1.0.0", &[PROTOCOL]);
        fixture
    };
    fixture.install().unwrap();
    std::fs::remove_file(fixture.store.version_dir("1.0.0").join(HOST)).unwrap();
    assert!(matches!(
        fixture.store.status(PROTOCOL),
        RuntimeStatus::Broken { .. }
    ));

    assert_eq!(fixture.install().unwrap(), Placement::Current);

    let launch = fixture.store.prepare_launch(PROTOCOL).unwrap();
    assert_eq!(launch.version, "1.0.0");
    assert!(launch.binary.is_file());
    assert_eq!(fixture.versions(), ["1.0.0"]);
}

#[test]
fn a_runtime_release_past_the_first_page_of_the_feed_is_still_offered() {
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    let runtime_page = fixture.fetch.files.lock().unwrap()[FEED].clone();
    let app_releases: Vec<serde_json::Value> = (0..100)
        .map(|index| serde_json::json!({"tag_name": format!("v0.{index}.0"), "assets": []}))
        .collect();
    fixture
        .fetch
        .put(FEED, serde_json::to_vec(&app_releases).unwrap());
    fixture.fetch.put(&format!("{FEED}?page=2"), runtime_page);

    assert_eq!(fixture.offer().version, "1.0.0");
    assert!(
        !fixture.fetch.fetched().contains(&format!("{FEED}?page=4")),
        "the feed stops at the page that fails"
    );
}

#[cfg(unix)]
#[test]
fn a_staged_runtime_that_cannot_be_recorded_leaves_the_current_one_starting() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::new();
    fixture.publish("1.0.0", &[PROTOCOL]);
    fixture.install().unwrap();
    fixture.publish("1.1.0", &[PROTOCOL]);
    assert_eq!(
        fixture.installer().check_for_update(FEED, TARGET),
        UpdateOutcome::Staged("1.1.0".to_string())
    );
    let root = fixture.store.root().to_path_buf();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
    let writable = std::fs::write(root.join("probe"), b"").is_ok();

    let launch = fixture.store.prepare_launch(PROTOCOL);

    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    if writable {
        return;
    }
    let launch = launch.unwrap();
    assert_eq!(launch.version, "1.0.0");
    assert!(!launch.trial);
    assert_eq!(fixture.store.state().staged.as_deref(), Some("1.1.0"));
    assert_eq!(fixture.versions(), ["1.0.0", "1.1.0"]);
}
