use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use paneflow_minisign::PublicKey;
use semver::Version;

use crate::archive::{unpack, verify_sha256, verify_signature};
use crate::error::InstallError;
use crate::feed::{Discovery, Fetch, Offer, discover, read_bounded};
use crate::manifest::{MAX_ARCHIVE_BYTES, MAX_INDEX_BYTES};
use crate::store::{Placement, RuntimeStatus, Store};
use crate::trust::PlatformTrust;

const CHUNK_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub downloaded: u64,
    pub total: u64,
}

pub struct Installer<'a> {
    pub fetch: &'a dyn Fetch,
    pub keys: &'a [PublicKey],
    pub store: &'a Store,
    pub protocol: u32,
    pub trust: &'a dyn PlatformTrust,
}

impl Installer<'_> {
    pub fn install(
        &self,
        offer: &Offer,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Placement, InstallError> {
        if self.keys.is_empty() {
            return Err(InstallError::Signature(
                "no verification key is embedded in this build, so no runtime can be trusted"
                    .to_string(),
            ));
        }
        if offer.bytes > MAX_ARCHIVE_BYTES {
            return Err(InstallError::TooLarge {
                limit: MAX_ARCHIVE_BYTES,
            });
        }
        self.store.clear_scratch();
        let downloads = self.store.downloads_dir();
        std::fs::create_dir_all(&downloads).map_err(io_error)?;
        let partial = downloads.join(format!("{}.partial", offer.archive_name));
        let result = self.fetch_verified(offer, &partial, cancel, progress);
        let placement = result.and_then(|()| {
            let staging = self.store.new_staging_dir().map_err(io_error)?;
            let unpacked = unpack(
                &partial,
                &staging,
                &offer.version,
                &offer.target,
                self.store.host_name(),
            );
            let placed = unpacked.and_then(|unpacked| {
                if !unpacked.manifest.speaks(self.protocol) {
                    return Err(InstallError::Manifest(format!(
                        "the archive speaks protocol {:?} and this Paneflow needs {}",
                        unpacked.manifest.protocol_versions, self.protocol
                    )));
                }
                self.trust
                    .check(&unpacked.dir, &unpacked.manifest)
                    .map_err(InstallError::Untrusted)?;
                self.store
                    .add_version(&unpacked.dir, self.protocol)
                    .map_err(io_error)
            });
            let _ = std::fs::remove_dir_all(&staging);
            placed
        });
        let _ = std::fs::remove_file(&partial);
        placement
    }

    fn fetch_verified(
        &self,
        offer: &Offer,
        partial: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), InstallError> {
        download(self.fetch, offer, partial, cancel, progress)?;
        let signature = read_bounded(self.fetch, &offer.signature_url, MAX_INDEX_BYTES)
            .map_err(|error| InstallError::Network(error.to_string()))?;
        let signature = String::from_utf8(signature)
            .map_err(|_| InstallError::Signature("the signature is not text".to_string()))?;
        verify_signature(partial, &signature, self.keys)?;
        verify_sha256(partial, &offer.sha256)
    }

    pub fn check_for_update(&self, feed_url: &str, target: &str) -> UpdateOutcome {
        let RuntimeStatus::Installed(current) = self.store.status(self.protocol) else {
            return UpdateOutcome::NotInstalled;
        };
        let rejected = self.store.state().rejected;
        let discovery = match discover(
            self.fetch,
            feed_url,
            self.keys,
            self.protocol,
            target,
            &rejected,
        ) {
            Ok(discovery) => discovery,
            Err(error) => return UpdateOutcome::Failed(error.to_string()),
        };
        let Discovery { offer, skipped } = discovery;
        for skipped in &skipped {
            log::info!(
                "browser runtime: skipping {}: {}",
                skipped.version,
                skipped.reason
            );
        }
        let Some(offer) = offer else {
            return UpdateOutcome::UpToDate { skipped };
        };
        let newer = match (
            Version::parse(&offer.version),
            Version::parse(&current.version),
        ) {
            (Ok(offered), Ok(installed)) => offered > installed,
            _ => false,
        };
        if !newer || current.staged.as_deref() == Some(offer.version.as_str()) {
            return UpdateOutcome::UpToDate { skipped };
        }
        let never = AtomicBool::new(false);
        match self.install(&offer, &never, &mut |_| {}) {
            Ok(Placement::Staged) => UpdateOutcome::Staged(offer.version),
            Ok(Placement::Current) => UpdateOutcome::UpToDate { skipped },
            Err(error) => UpdateOutcome::Failed(error.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    NotInstalled,
    UpToDate { skipped: Vec<crate::feed::Skipped> },
    Staged(String),
    Failed(String),
}

fn io_error(error: std::io::Error) -> InstallError {
    InstallError::Io(error.to_string())
}

fn download(
    fetch: &dyn Fetch,
    offer: &Offer,
    partial: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), InstallError> {
    let mut reader = fetch
        .open(&offer.archive_url)
        .map_err(|error| InstallError::Network(error.to_string()))?;
    let mut file = File::create(partial).map_err(io_error)?;
    let mut buffer = vec![0u8; CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    progress(Progress {
        downloaded,
        total: offer.bytes,
    });
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(InstallError::Cancelled);
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(InstallError::Network(error.to_string())),
        };
        downloaded += read as u64;
        if downloaded > offer.bytes {
            return Err(InstallError::TooLarge { limit: offer.bytes });
        }
        file.write_all(buffer.get(..read).unwrap_or_default())
            .map_err(io_error)?;
        progress(Progress {
            downloaded,
            total: offer.bytes,
        });
    }
    if downloaded != offer.bytes {
        return Err(InstallError::Network(format!(
            "received {downloaded} of {} bytes",
            offer.bytes
        )));
    }
    file.sync_all().map_err(io_error)?;
    Ok(())
}

pub fn partial_path(store: &Store, offer: &Offer) -> PathBuf {
    store
        .downloads_dir()
        .join(format!("{}.partial", offer.archive_name))
}
