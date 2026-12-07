use std::collections::BTreeMap;

use semver::Version;
use serde::{Deserialize, Serialize};

pub const MANIFEST_SCHEMA: u32 = 1;

pub const MANIFEST_FILE_NAME: &str = "runtime.json";

pub const RELEASE_TAG_PREFIX: &str = "browser-runtime-v";

pub const ASSET_PREFIX: &str = "paneflow-browser-runtime-";

pub const ARCHIVE_EXTENSION: &str = ".tar.zst";

pub const MAX_ARCHIVE_BYTES: u64 = 500 * 1024 * 1024;

pub const MAX_INDEX_BYTES: u64 = 64 * 1024;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const CURRENT_TARGET: &str = "x86_64-unknown-linux-gnu";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const CURRENT_TARGET: &str = "aarch64-unknown-linux-gnu";
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub const CURRENT_TARGET: &str = "aarch64-apple-darwin";
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub const CURRENT_TARGET: &str = "x86_64-pc-windows-msvc";
#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64"),
)))]
pub const CURRENT_TARGET: &str = "unsupported";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeManifest {
    pub schema: u32,
    pub runtime_version: String,
    pub target: String,
    pub cef_version: String,
    pub chromium_version: String,
    pub cef_archive_sha256: String,
    pub protocol_versions: Vec<u32>,
    pub host_binary: String,
}

impl RuntimeManifest {
    pub fn speaks(&self, protocol: u32) -> bool {
        self.protocol_versions.contains(&protocol)
    }

    pub fn version(&self) -> Option<Version> {
        Version::parse(&self.runtime_version).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexAsset {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseIndex {
    pub schema: u32,
    pub runtime_version: String,
    pub cef_version: String,
    pub protocol_versions: Vec<u32>,
    pub assets: BTreeMap<String, IndexAsset>,
}

impl ReleaseIndex {
    pub fn speaks(&self, protocol: u32) -> bool {
        self.protocol_versions.contains(&protocol)
    }
}

pub fn release_tag(version: &str) -> String {
    format!("{RELEASE_TAG_PREFIX}{version}")
}

pub fn archive_stem(version: &str, target: &str) -> String {
    format!("{ASSET_PREFIX}{version}-{target}")
}

pub fn archive_name(version: &str, target: &str) -> String {
    format!("{}{ARCHIVE_EXTENSION}", archive_stem(version, target))
}

pub fn index_name(version: &str) -> String {
    format!("{ASSET_PREFIX}{version}.json")
}

pub fn host_executable_path(host: &str) -> String {
    host_executable_path_for(host, CURRENT_TARGET)
}

pub fn host_executable_path_for(host: &str, target: &str) -> String {
    if target.ends_with("-apple-darwin") {
        format!("{host}.app/Contents/MacOS/{host}")
    } else if target.ends_with("-windows-msvc") {
        format!("{host}.exe")
    } else {
        host.to_string()
    }
}

pub fn is_valid_version(version: &str) -> bool {
    Version::parse(version).is_ok_and(|parsed| parsed.build.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_names_carry_the_runtime_version_and_the_target() {
        assert_eq!(release_tag("1.2.0"), "browser-runtime-v1.2.0");
        assert_eq!(
            archive_name("1.2.0", "x86_64-unknown-linux-gnu"),
            "paneflow-browser-runtime-1.2.0-x86_64-unknown-linux-gnu.tar.zst"
        );
        assert_eq!(index_name("1.2.0"), "paneflow-browser-runtime-1.2.0.json");
    }

    #[test]
    fn only_a_plain_semantic_version_names_a_runtime() {
        assert!(is_valid_version("1.0.0"));
        assert!(is_valid_version("1.0.0-rc.1"));
        assert!(!is_valid_version("1.0"));
        assert!(!is_valid_version("../1.0.0"));
        assert!(!is_valid_version("1.0.0+build"));
    }

    #[test]
    fn the_macos_host_runs_from_inside_its_application_bundle() {
        assert_eq!(
            host_executable_path_for("paneflow-browser-host", "aarch64-apple-darwin"),
            "paneflow-browser-host.app/Contents/MacOS/paneflow-browser-host"
        );
        assert_eq!(
            host_executable_path_for("paneflow-browser-host", "x86_64-unknown-linux-gnu"),
            "paneflow-browser-host"
        );
        assert_eq!(
            host_executable_path_for("paneflow-browser-host", "x86_64-pc-windows-msvc"),
            "paneflow-browser-host.exe"
        );
    }

    #[test]
    fn a_manifest_rejects_unknown_fields() {
        let text = r#"{"schema":1,"runtime_version":"1.0.0","target":"t","cef_version":"c","chromium_version":"k","cef_archive_sha256":"s","protocol_versions":[10],"host_binary":"h","extra":1}"#;
        assert!(serde_json::from_str::<RuntimeManifest>(text).is_err());
    }
}
