#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

mod archive;
mod error;
mod feed;
mod install;
mod manifest;
mod store;
mod trust;

pub use archive::{
    MAX_UNPACKED_BYTES, sha256_hex, unpack, validate, verify_sha256, verify_signature,
};
pub use error::{FetchError, InstallError};
pub use feed::{
    DEFAULT_FEED_URL, Discovery, FEED_ENV, Fetch, Offer, Skipped, discover, read_bounded,
};
pub use install::{Installer, Progress, UpdateOutcome, partial_path};
pub use manifest::{
    ARCHIVE_EXTENSION, ASSET_PREFIX, CURRENT_TARGET, IndexAsset, MANIFEST_FILE_NAME,
    MANIFEST_SCHEMA, MAX_ARCHIVE_BYTES, RELEASE_TAG_PREFIX, ReleaseIndex, RuntimeManifest,
    archive_name, archive_stem, host_executable_path, host_executable_path_for, index_name,
    is_valid_version, release_tag,
};
pub use paneflow_minisign::PublicKey;
pub use store::{
    InstalledRuntime, Launch, Placement, RuntimeSource, RuntimeStatus, STATE_FILE_NAME,
    SYSTEM_RUNTIME_DIR, Store, StoreState, VERSIONS_DIR_NAME, read_manifest,
};
pub use trust::{
    APPLE_TEAM_ID, Authenticode, CodeSignature, MinisignOnly, PlatformTrust, WINDOWS_PUBLISHER,
    authenticode_targets, host_bundle, platform_trust, publisher_matches, team_requirement,
};
