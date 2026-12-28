use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    Network(String),
    IntegrityMismatch {
        expected: String,
        got: String,
    },
    Fuse2Missing,
    DiskFull {
        path: PathBuf,
    },
    ReleaseAssetMissing {
        url: String,
    },
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    UpdateToolMissing {
        url: String,
    },
    ReleaseUnsigned,
    HttpStatus {
        what: &'static str,
        status: u16,
    },
    RedirectRefused {
        from: String,
        to: Option<String>,
    },
    TooManyRedirects,
    ProxyRefused {
        status: Option<u16>,
    },
    InstallDeclined {
        message: String,
    },
    InstallFailed {
        log_path: PathBuf,
    },
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    EnvironmentBroken {
        message: String,
    },
    Timeout,
    Other(String),
}

const SIGN_IN_ADVICE: &str =
    "If your network has a sign-in page, sign in from a browser, then retry.";

fn advice_for_status(status: u16) -> &'static str {
    match status {
        401 | 403 => "If it happens again, check whether a proxy or a firewall blocks GitHub.",
        408 | 425 | 429 | 500..=599 => "Retry later.",
        _ => "A proxy or your network may have replaced the answer. Check them, then retry.",
    }
}

fn status_from_proxy(reason: &str) -> Option<u16> {
    reason
        .strip_prefix("proxy server responded ")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

impl UpdateError {
    pub fn automatic_retries(&self) -> u32 {
        match self {
            UpdateError::ReleaseUnsigned
            | UpdateError::ReleaseAssetMissing { .. }
            | UpdateError::HttpStatus { .. }
            | UpdateError::RedirectRefused { .. }
            | UpdateError::TooManyRedirects
            | UpdateError::ProxyRefused { .. } => u32::MAX,
            UpdateError::Network(_) | UpdateError::Timeout => 3,
            UpdateError::UpdateToolMissing { .. }
            | UpdateError::IntegrityMismatch { .. }
            | UpdateError::Fuse2Missing
            | UpdateError::DiskFull { .. }
            | UpdateError::InstallDeclined { .. }
            | UpdateError::InstallFailed { .. }
            | UpdateError::EnvironmentBroken { .. }
            | UpdateError::Other(_) => 0,
        }
    }

    pub fn user_message(&self) -> String {
        match self {
            UpdateError::Network(_) => {
                "Update failed: no connection. Retry when online.".to_string()
            }
            UpdateError::IntegrityMismatch { .. } => {
                "Update failed: downloaded file is corrupt or tampered. Retry or download manually."
                    .to_string()
            }
            UpdateError::Fuse2Missing => {
                "Update requires FUSE 2. Run: `./paneflow-*.AppImage --appimage-extract-and-run` - or install libfuse2."
                    .to_string()
            }
            UpdateError::DiskFull { path } => {
                if path.as_os_str().is_empty() {
                    "Update failed: disk full. Free space and retry.".to_string()
                } else {
                    format!(
                        "Update failed: disk full at `{}`. Free space and retry.",
                        path.display()
                    )
                }
            }
            UpdateError::ReleaseAssetMissing { url } => format!(
                "Update failed: this release has no file at {url}. It may still be uploading. Retry later."
            ),
            UpdateError::UpdateToolMissing { url } => format!(
                "Update blocked: the AppImage update tool is no longer published ({url}). Please file a bug - PaneFlow needs a refreshed release pin."
            ),
            UpdateError::ReleaseUnsigned => {
                "Update refused: this release is not signed. Your current version stays in place. Wait for a signed release."
                    .to_string()
            }
            UpdateError::HttpStatus { status: 407, .. }
            | UpdateError::ProxyRefused { status: Some(407) } => {
                "Update failed: your proxy asks for a login (HTTP 407). Add the user name and password to your proxy address (HTTPS_PROXY), then restart PaneFlow."
                    .to_string()
            }
            UpdateError::HttpStatus { what, status } => format!(
                "Update failed: the server or a proxy answered HTTP {status} to the request for the {what}. {}",
                advice_for_status(*status)
            ),
            UpdateError::RedirectRefused { to: Some(to), .. } => format!(
                "Update stopped: the download was redirected to {to}, an address PaneFlow does not accept. {SIGN_IN_ADVICE}"
            ),
            UpdateError::RedirectRefused { from, to: None } => format!(
                "Update stopped: {from} redirected the download to an address PaneFlow does not accept. {SIGN_IN_ADVICE}"
            ),
            UpdateError::TooManyRedirects => format!(
                "Update stopped: the download was redirected too many times. {SIGN_IN_ADVICE}"
            ),
            UpdateError::ProxyRefused {
                status: Some(status),
            } => format!(
                "Update failed: your proxy refused the connection (HTTP {status}). {}",
                advice_for_status(*status)
            ),
            UpdateError::ProxyRefused { status: None } => {
                "Update failed: your proxy closed the connection without an answer. Check your proxy settings, then retry."
                    .to_string()
            }
            UpdateError::InstallDeclined { message } => message.clone(),
            UpdateError::InstallFailed { log_path } => {
                if log_path.as_os_str().is_empty() {
                    "Update install failed. Retry later, or update via your package manager directly.".to_string()
                } else {
                    format!(
                        "Update install failed. Verbose log saved to `{}` - attach it to a bug report.",
                        log_path.display()
                    )
                }
            }
            UpdateError::EnvironmentBroken { message } => message.clone(),
            UpdateError::Timeout => {
                "Update timed out. The download or install stalled - retry when your connection is stable."
                    .to_string()
            }
            UpdateError::Other(msg) => msg.clone(),
        }
    }

    pub fn classify(err: &anyhow::Error) -> Self {
        for cause in err.chain() {
            if let Some(tag) = cause.downcast_ref::<UpdateError>() {
                return tag.clone();
            }
            if let Some(mm) = cause.downcast_ref::<IntegrityMismatch>() {
                return UpdateError::IntegrityMismatch {
                    expected: mm.expected.clone(),
                    got: mm.got.clone(),
                };
            }
            if let Some(paneflow_http::Error::Timeout(_)) =
                cause.downcast_ref::<paneflow_http::Error>()
            {
                return UpdateError::Network(format!("{err:#}"));
            }
            if let Some(paneflow_http::Error::ConnectProxyFailed(reason)) =
                cause.downcast_ref::<paneflow_http::Error>()
            {
                return UpdateError::ProxyRefused {
                    status: status_from_proxy(reason),
                };
            }
            if let Some(io) = cause.downcast_ref::<std::io::Error>()
                && is_disk_full(io)
            {
                return UpdateError::DiskFull {
                    path: PathBuf::new(),
                };
            }
        }
        let full = format!("{err:#}");
        let lower = full.to_ascii_lowercase();
        if lower.contains("libfuse.so.2")
            || lower.contains("libfuse2")
            || lower.contains("appimage-extract-and-run")
            || lower.contains("failed to exec fusermount")
        {
            return UpdateError::Fuse2Missing;
        }
        if lower.contains("no space left") || lower.contains("disk full") {
            return UpdateError::DiskFull {
                path: PathBuf::new(),
            };
        }
        if lower.contains("failed integrity check")
            || lower.contains("integrity check")
            || lower.contains("checksum")
            || lower.contains("hash mismatch")
        {
            return UpdateError::IntegrityMismatch {
                expected: String::new(),
                got: String::new(),
            };
        }
        if lower.contains("exceeded its deadline") {
            return UpdateError::Timeout;
        }
        if lower.contains("could not fetch integrity checksum")
            || lower.contains("could not download update")
            || lower.contains("could not download update tool")
            || lower.contains("try again when online")
            || lower.contains("could not resolve host")
            || lower.contains("could not connect")
            || lower.contains("failed to connect")
            || lower.contains("network is unreachable")
            || lower.contains("no such host")
            || lower.contains("timed out")
            || lower.contains("timeout")
        {
            return UpdateError::Network(full);
        }
        UpdateError::Other(full)
    }
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.user_message())
    }
}

impl std::error::Error for UpdateError {}

#[derive(Debug, Clone)]
pub struct IntegrityMismatch {
    pub expected: String,
    pub got: String,
}

impl std::fmt::Display for IntegrityMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Downloaded file failed integrity check. Retry or download manually. (expected {}, got {})",
            self.expected, self.got
        )
    }
}

impl std::error::Error for IntegrityMismatch {}

pub fn is_disk_full(err: &std::io::Error) -> bool {
    matches!(err.kind(), std::io::ErrorKind::StorageFull) || is_unix_disk_full(err)
}

#[cfg(unix)]
fn is_unix_disk_full(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(libc::ENOSPC)
}

#[cfg(not(unix))]
fn is_unix_disk_full(_err: &std::io::Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io_err(kind: std::io::ErrorKind) -> std::io::Error {
        std::io::Error::new(kind, "synthetic")
    }

    #[test]
    fn every_tagged_update_error_is_recovered_bare_and_through_its_context() {
        let cases = [
            (UpdateError::Fuse2Missing, None),
            (UpdateError::Timeout, None),
            (
                UpdateError::ReleaseAssetMissing {
                    url: "https://example.test/asset.AppImage".into(),
                },
                Some("self-update/appimage"),
            ),
            (
                UpdateError::InstallDeclined {
                    message: "Unable to replace /Applications/PaneFlow.app - reinstall manually"
                        .into(),
                },
                Some("self-update/dmg"),
            ),
            (
                UpdateError::InstallFailed {
                    log_path: PathBuf::from(
                        "C:\\Users\\u\\AppData\\Local\\Temp\\paneflow-msi-1234.log",
                    ),
                },
                Some("self-update/msi"),
            ),
            (
                UpdateError::EnvironmentBroken {
                    message:
                        "msiexec.exe not found on PATH - Windows system install appears broken"
                            .into(),
                },
                Some("self-update/msi"),
            ),
            (
                UpdateError::InstallDeclined {
                    message: "Authentication cancelled".into(),
                },
                Some("pkexec exited with code 126"),
            ),
            (
                UpdateError::EnvironmentBroken {
                    message: "pkexec returned 127 (no polkit agent or command missing)".into(),
                },
                Some("pkexec exited with code 127"),
            ),
            (
                UpdateError::InstallFailed {
                    log_path: PathBuf::new(),
                },
                Some("pkexec exited with code 1"),
            ),
            (
                UpdateError::Other("package manager killed by signal 9".into()),
                Some("pkexec killed by signal 9"),
            ),
        ];
        for (tagged, context) in cases {
            let mut err = anyhow::Error::new(tagged.clone());
            if let Some(context) = context {
                err = err.context(context);
            }
            assert_eq!(UpdateError::classify(&err), tagged);
        }
        assert!(!UpdateError::Timeout.user_message().is_empty());
    }

    #[test]
    fn classify_extracts_integrity_mismatch_digests() {
        let mm = IntegrityMismatch {
            expected: "a".repeat(64),
            got: "b".repeat(64),
        };
        let err = anyhow::Error::new(mm)
            .context("download asset")
            .context("self-update/targz");
        match UpdateError::classify(&err) {
            UpdateError::IntegrityMismatch { expected, got } => {
                assert_eq!(expected, "a".repeat(64));
                assert_eq!(got, "b".repeat(64));
            }
            other => panic!("expected IntegrityMismatch, got {other:?}"),
        }
    }

    #[test]
    fn classify_disk_full_via_storage_full_kind() {
        let err = anyhow::Error::new(io_err(std::io::ErrorKind::StorageFull))
            .context("write chunk to disk");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::DiskFull { .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn classify_disk_full_via_raw_errno() {
        let err = anyhow::Error::new(std::io::Error::from_raw_os_error(libc::ENOSPC))
            .context("create cache dir");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::DiskFull { .. }
        ));
    }

    #[test]
    fn classify_disk_full_via_substring_fallback() {
        let err = anyhow::anyhow!("extract tar.gz into scratch dir: No space left on device");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::DiskFull { .. }
        ));
    }

    #[test]
    fn classify_network_via_context_message() {
        let err = anyhow::anyhow!("Could not download update. Try again when online.");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::Network(_)
        ));
    }

    #[test]
    fn classify_network_via_resolve_host() {
        let err = anyhow::anyhow!("curl: (6) Could not resolve host: github.com");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::Network(_)
        ));
    }

    #[test]
    fn classify_fuse2_missing_variants() {
        for msg in [
            "error while loading shared libraries: libfuse.so.2",
            "failed to exec fusermount: No such file or directory",
            "try running with --appimage-extract-and-run",
            "libfuse2 is not installed",
        ] {
            let err = anyhow::Error::msg(msg.to_string());
            assert!(
                matches!(UpdateError::classify(&err), UpdateError::Fuse2Missing),
                "msg {msg:?} → {:?}",
                UpdateError::classify(&err)
            );
        }
    }

    #[test]
    fn classify_integrity_via_keyword_fallback() {
        let err = anyhow::anyhow!("zsync2: checksum verification failed");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::IntegrityMismatch { .. }
        ));
    }

    #[test]
    fn classify_ureq_timeout_variant_as_network() {
        let err = anyhow::Error::new(paneflow_http::Error::Timeout(
            paneflow_http::Timeout::Global,
        ))
        .context("update checker main loop");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::Network(_)
        ));
    }

    #[test]
    fn classify_integrity_keyword_shadowed_by_timeout_substring() {
        let err = anyhow::anyhow!("zsync2: checksum timed out waiting for block");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::IntegrityMismatch { .. }
        ));
    }

    #[test]
    fn classify_ureq_timeout_via_substring_fallback() {
        let err = anyhow::anyhow!("stream tarball to disk: request timed out");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::Network(_)
        ));
        let err = anyhow::anyhow!("ureq: timeout");
        assert!(matches!(
            UpdateError::classify(&err),
            UpdateError::Network(_)
        ));
    }

    #[test]
    fn classify_process_deadline_as_timeout() {
        let err = anyhow::anyhow!("process exceeded its deadline and was killed");
        assert!(matches!(UpdateError::classify(&err), UpdateError::Timeout));
    }

    #[test]
    fn classify_other_for_unclassifiable_error() {
        let err = anyhow::anyhow!("some totally unexpected garbage");
        match UpdateError::classify(&err) {
            UpdateError::Other(msg) => assert!(msg.contains("unexpected garbage")),
            other => panic!("expected Other, got {other:?}"),
        }
    }

    #[test]
    fn user_message_matches_prd_copy_network() {
        assert_eq!(
            UpdateError::Network("any".into()).user_message(),
            "Update failed: no connection. Retry when online."
        );
    }

    #[test]
    fn user_message_matches_prd_copy_integrity() {
        assert_eq!(
            UpdateError::IntegrityMismatch {
                expected: "a".into(),
                got: "b".into(),
            }
            .user_message(),
            "Update failed: downloaded file is corrupt or tampered. Retry or download manually."
        );
    }

    #[test]
    fn user_message_matches_prd_copy_fuse2() {
        let got = UpdateError::Fuse2Missing.user_message();
        assert!(got.contains("FUSE 2"));
        assert!(got.contains("--appimage-extract-and-run"));
        assert!(got.contains("libfuse2"));
    }

    #[test]
    fn user_message_disk_full_includes_path_when_set() {
        let err = UpdateError::DiskFull {
            path: PathBuf::from("/home/u/.cache/paneflow"),
        };
        let msg = err.user_message();
        assert!(msg.contains("disk full"));
        assert!(msg.contains("/home/u/.cache/paneflow"));
        assert!(msg.contains("Free space and retry"));
    }

    #[test]
    fn user_message_disk_full_omits_path_when_empty() {
        let err = UpdateError::DiskFull {
            path: PathBuf::new(),
        };
        let msg = err.user_message();
        assert!(msg.contains("disk full"));
        assert!(!msg.contains("at `"));
    }

    #[test]
    fn user_message_other_passes_through_raw() {
        let err = UpdateError::Other("raw detail".into());
        assert_eq!(err.user_message(), "raw detail");
    }

    #[test]
    fn user_message_release_asset_missing_includes_url() {
        let err = UpdateError::ReleaseAssetMissing {
            url: "https://example.test/tool.AppImage".into(),
        };
        let msg = err.user_message();
        assert!(
            msg.contains("https://example.test/tool.AppImage"),
            "got: {msg}"
        );
        assert!(msg.contains("this release has no file"), "got: {msg}");
        assert!(!msg.contains("pin"), "got: {msg}");
    }

    #[test]
    fn a_missing_update_tool_asks_for_a_refreshed_pin() {
        let url = "https://example.test/tool.AppImage".to_string();
        let msg = UpdateError::UpdateToolMissing { url: url.clone() }.user_message();
        assert!(msg.contains(&url), "got: {msg}");
        assert!(msg.contains("refreshed release pin"), "got: {msg}");
    }

    #[test]
    fn retry_later_is_advised_only_where_waiting_can_help() {
        for status in [300, 304, 401, 403, 407, 408, 410, 429, 500, 503] {
            for error in [
                UpdateError::HttpStatus {
                    what: "update file",
                    status,
                },
                UpdateError::ProxyRefused {
                    status: Some(status),
                },
            ] {
                let msg = error.user_message();
                assert!(msg.contains(&format!("HTTP {status}")), "got: {msg}");
                assert_eq!(
                    msg.contains("Retry later"),
                    matches!(status, 408 | 429 | 500 | 503),
                    "got: {msg}"
                );
                assert_eq!(msg.contains("password"), status == 407, "got: {msg}");
            }
        }
    }

    #[test]
    fn user_message_install_declined_passes_through() {
        let err = UpdateError::InstallDeclined {
            message: "Unable to replace /Applications/PaneFlow.app - reinstall manually".into(),
        };
        assert_eq!(
            err.user_message(),
            "Unable to replace /Applications/PaneFlow.app - reinstall manually"
        );
    }

    #[test]
    fn user_message_install_failed_includes_log_path() {
        let err = UpdateError::InstallFailed {
            log_path: PathBuf::from("C:\\Temp\\paneflow-msi-9.log"),
        };
        let msg = err.user_message();
        assert!(msg.contains("C:\\Temp\\paneflow-msi-9.log"), "got: {msg}");
        assert!(msg.contains("Update install failed"), "got: {msg}");
    }

    #[test]
    fn user_message_environment_broken_passes_through() {
        let err = UpdateError::EnvironmentBroken {
            message: "msiexec.exe not found on PATH".into(),
        };
        assert_eq!(err.user_message(), "msiexec.exe not found on PATH");
    }

    #[test]
    fn user_message_install_failed_handles_empty_path() {
        let err = UpdateError::InstallFailed {
            log_path: PathBuf::new(),
        };
        let msg = err.user_message();
        assert!(msg.contains("Update install failed"), "got: {msg}");
        assert!(
            !msg.contains("``"),
            "empty-backticks leaked into user-visible copy: {msg}"
        );
        assert!(
            !msg.contains("`` -"),
            "empty-path placeholder leaked into user-visible copy: {msg}"
        );
        assert!(
            msg.to_ascii_lowercase().contains("package manager"),
            "empty-path branch should point the user at their package manager: {msg}"
        );
        assert!(
            !msg.contains("Verbose log saved"),
            "empty-path branch must not advertise a log file that does not exist: {msg}"
        );
    }
}
