use std::path::{Path, PathBuf};

use crate::manifest::RuntimeManifest;

pub const APPLE_TEAM_ID: &str = "228F9H5P95";

pub const WINDOWS_PUBLISHER: &str = "StriveX";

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

pub fn authenticode_targets(runtime_dir: &Path, host: &str) -> Result<Vec<PathBuf>, String> {
    let engine = runtime_dir.join(format!("{host}.dll"));
    let mut targets = Vec::new();
    let mut pending = vec![runtime_dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            if kind.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| {
                extension.eq_ignore_ascii_case("exe") || extension.eq_ignore_ascii_case("dll")
            }) {
                targets.push(path);
            }
        }
    }
    let bootstrap = runtime_dir.join(format!("{host}.exe"));
    for required in [&bootstrap, &engine] {
        if !required.is_file() {
            return Err(format!("the runtime has no {}", required.display()));
        }
    }
    targets.sort();
    Ok(targets)
}

pub fn publisher_matches(organizations: &[String], pinned: &str) -> bool {
    organizations
        .iter()
        .any(|organization| organization == pinned)
}

pub struct Authenticode {
    pub publisher: &'static str,
}

impl PlatformTrust for Authenticode {
    fn check(&self, runtime_dir: &Path, manifest: &RuntimeManifest) -> Result<(), String> {
        for file in authenticode_targets(runtime_dir, &manifest.host_binary)? {
            let organizations = signer_organizations(&file).map_err(|reason| {
                format!("{} is not trusted by Windows: {reason}", file.display())
            })?;
            if !publisher_matches(&organizations, self.publisher) {
                return Err(format!(
                    "{} is signed by {}, not by Paneflow's publisher {}",
                    file.display(),
                    if organizations.is_empty() {
                        "a certificate without an organization".to_string()
                    } else {
                        organizations.join(", ")
                    },
                    self.publisher
                ));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn signer_organizations(file: &Path) -> Result<Vec<String>, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Cryptography::{
        CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME,
    };
    use windows_sys::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
        WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    };

    let wide: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: u32::try_from(std::mem::size_of::<WINTRUST_FILE_INFO>()).unwrap_or(0),
        pcwszFilePath: wide.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = u32::try_from(std::mem::size_of::<WINTRUST_DATA>()).unwrap_or(0);
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous = WINTRUST_DATA_0 { pFile: &mut info };
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE as _,
            &mut action,
            (&raw mut data).cast(),
        )
    };
    let organizations = if status == 0 {
        let mut names = Vec::new();
        let provider = unsafe { WTHelperProvDataFromStateData(data.hWVTStateData as HANDLE) };
        let signer = if provider.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) }
        };
        if !signer.is_null() && unsafe { (*signer).csCertChain } > 0 {
            let leaf = unsafe { (*(*signer).pasCertChain).pCert };
            let mut buffer = [0u16; 512];
            let length = unsafe {
                CertGetNameStringW(
                    leaf,
                    CERT_NAME_ATTR_TYPE,
                    0,
                    szOID_ORGANIZATION_NAME.cast(),
                    buffer.as_mut_ptr(),
                    u32::try_from(buffer.len()).unwrap_or(0),
                )
            };
            let end = usize::try_from(length).unwrap_or(0).saturating_sub(1);
            let name = String::from_utf16_lossy(&buffer[..end.min(buffer.len())]);
            if !name.is_empty() {
                names.push(name);
            }
        }
        Ok(names)
    } else {
        Err(format!(
            "WinVerifyTrust answered {:#010x}",
            status.cast_unsigned()
        ))
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE as _,
            &mut action,
            (&raw mut data).cast(),
        )
    };
    organizations
}

#[cfg(not(windows))]
fn signer_organizations(file: &Path) -> Result<Vec<String>, String> {
    Err(format!(
        "Authenticode signatures are checked on Windows only ({})",
        file.display()
    ))
}

#[cfg(target_os = "macos")]
pub fn platform_trust() -> &'static dyn PlatformTrust {
    static TRUST: CodeSignature = CodeSignature {
        team_id: APPLE_TEAM_ID,
    };
    &TRUST
}

#[cfg(windows)]
pub fn platform_trust() -> &'static dyn PlatformTrust {
    static TRUST: Authenticode = Authenticode {
        publisher: WINDOWS_PUBLISHER,
    };
    &TRUST
}

#[cfg(not(any(target_os = "macos", windows)))]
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

    fn windows_manifest() -> RuntimeManifest {
        serde_json::from_str(
            r#"{"schema":1,"runtime_version":"1.0.0","target":"x86_64-pc-windows-msvc","cef_version":"c","chromium_version":"k","cef_archive_sha256":"s","protocol_versions":[10],"host_binary":"paneflow-browser-host"}"#,
        )
        .unwrap()
    }

    #[test]
    fn every_executable_and_library_is_checked_and_the_bootstrap_and_engine_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("locales")).unwrap();
        std::fs::write(dir.path().join("paneflow-browser-host.exe"), b"bootstrap").unwrap();
        std::fs::write(dir.path().join("libcef.dll"), b"cef").unwrap();
        std::fs::write(dir.path().join("locales").join("helper.EXE"), b"x").unwrap();
        let missing = authenticode_targets(dir.path(), "paneflow-browser-host").unwrap_err();
        assert!(missing.contains("paneflow-browser-host.dll"), "{missing}");
        std::fs::write(dir.path().join("paneflow-browser-host.dll"), b"engine").unwrap();
        let targets = authenticode_targets(dir.path(), "paneflow-browser-host").unwrap();
        let names: Vec<_> = targets
            .iter()
            .map(|path| path.strip_prefix(dir.path()).unwrap().to_path_buf())
            .collect();
        assert_eq!(
            names,
            vec![
                PathBuf::from("libcef.dll"),
                PathBuf::from("locales").join("helper.EXE"),
                PathBuf::from("paneflow-browser-host.dll"),
                PathBuf::from("paneflow-browser-host.exe"),
            ]
        );
    }

    #[test]
    fn only_the_pinned_organization_is_paneflow_s_publisher() {
        assert!(publisher_matches(
            &["StriveX".to_string()],
            WINDOWS_PUBLISHER
        ));
        assert!(!publisher_matches(
            &["Strivex-Evil-Clone".to_string()],
            WINDOWS_PUBLISHER
        ));
        assert!(!publisher_matches(
            &["Strivex".to_string()],
            WINDOWS_PUBLISHER
        ));
        assert!(!publisher_matches(
            &["strivex".to_string()],
            WINDOWS_PUBLISHER
        ));
        assert!(!publisher_matches(&[], WINDOWS_PUBLISHER));
    }

    #[test]
    fn an_unsigned_engine_is_refused_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let unsigned = std::env::current_exe().unwrap();
        std::fs::copy(&unsigned, dir.path().join("paneflow-browser-host.exe")).unwrap();
        std::fs::copy(&unsigned, dir.path().join("paneflow-browser-host.dll")).unwrap();
        let refused = Authenticode {
            publisher: WINDOWS_PUBLISHER,
        }
        .check(dir.path(), &windows_manifest())
        .unwrap_err();
        assert!(refused.contains("paneflow-browser-host.dll"), "{refused}");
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
