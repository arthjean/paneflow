use std::path::Path;

use crate::manifest::RuntimeManifest;

pub const APPLE_TEAM_ID: &str = "228F9H5P95";

pub trait PlatformTrust: Sync {
    fn check(&self, runtime_dir: &Path, manifest: &RuntimeManifest) -> Result<(), String>;
}

pub struct MinisignOnly;

impl PlatformTrust for MinisignOnly {
    fn check(&self, _runtime_dir: &Path, _manifest: &RuntimeManifest) -> Result<(), String> {
        Ok(())
    }
}

pub fn team_requirement(team_id: &str) -> String {
    format!("anchor apple generic and certificate leaf[subject.OU] = \"{team_id}\"")
}

pub fn host_bundle(runtime_dir: &Path, host: &str) -> std::path::PathBuf {
    runtime_dir.join(format!("{host}.app"))
}

pub struct CodeSignature {
    pub team_id: &'static str,
}

impl PlatformTrust for CodeSignature {
    fn check(&self, runtime_dir: &Path, manifest: &RuntimeManifest) -> Result<(), String> {
        let bundle = host_bundle(runtime_dir, &manifest.host_binary);
        if !bundle.is_dir() {
            return Err(format!("the runtime has no {}", bundle.display()));
        }
        let requirement = format!("-R={}", team_requirement(self.team_id));
        for arguments in [
            vec!["--verify", "--strict", "--deep"],
            vec!["--verify", "--deep", requirement.as_str()],
        ] {
            let output = std::process::Command::new("/usr/bin/codesign")
                .args(&arguments)
                .arg(&bundle)
                .output()
                .map_err(|error| format!("cannot run codesign: {error}"))?;
            if !output.status.success() {
                return Err(format!(
                    "its code signature is not Paneflow's (team {}): {}",
                    self.team_id,
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub fn platform_trust() -> &'static dyn PlatformTrust {
    static TRUST: CodeSignature = CodeSignature {
        team_id: APPLE_TEAM_ID,
    };
    &TRUST
}

#[cfg(not(target_os = "macos"))]
pub fn platform_trust() -> &'static dyn PlatformTrust {
    &MinisignOnly
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_requirement_pins_the_team_of_the_leaf_certificate() {
        assert_eq!(
            team_requirement("228F9H5P95"),
            "anchor apple generic and certificate leaf[subject.OU] = \"228F9H5P95\""
        );
    }

    #[test]
    fn a_runtime_without_its_bundle_fails_the_code_signature_check() {
        let dir = tempfile::tempdir().unwrap();
        let manifest: RuntimeManifest = serde_json::from_str(
            r#"{"schema":1,"runtime_version":"1.0.0","target":"aarch64-apple-darwin","cef_version":"c","chromium_version":"k","cef_archive_sha256":"s","protocol_versions":[10],"host_binary":"paneflow-browser-host"}"#,
        )
        .unwrap();
        let refused = CodeSignature {
            team_id: APPLE_TEAM_ID,
        }
        .check(dir.path(), &manifest)
        .unwrap_err();
        assert!(refused.contains("paneflow-browser-host.app"), "{refused}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_ad_hoc_signed_bundle_is_not_paneflow_s() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = host_bundle(dir.path(), "paneflow-browser-host");
        let executable = bundle.join("Contents/MacOS/paneflow-browser-host");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::copy("/usr/bin/true", &executable).unwrap();
        std::fs::write(
            bundle.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>paneflow-browser-host</string><key>CFBundleIdentifier</key><string>io.github.arthurdev44.paneflow.browser-host</string></dict></plist>"#,
        )
        .unwrap();
        let signed = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle)
            .status()
            .unwrap();
        assert!(signed.success());
        let manifest: RuntimeManifest = serde_json::from_str(
            r#"{"schema":1,"runtime_version":"1.0.0","target":"aarch64-apple-darwin","cef_version":"c","chromium_version":"k","cef_archive_sha256":"s","protocol_versions":[10],"host_binary":"paneflow-browser-host"}"#,
        )
        .unwrap();
        let refused = platform_trust().check(dir.path(), &manifest).unwrap_err();
        assert!(refused.contains("228F9H5P95"), "{refused}");
    }
}
