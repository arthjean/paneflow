use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Component, Path, PathBuf};

use paneflow_minisign::{PublicKey, VerifyError};
use sha2::{Digest, Sha256};

use crate::error::InstallError;
use crate::manifest::{MANIFEST_SCHEMA, RuntimeManifest, archive_stem};
use crate::store::read_manifest;

pub const MAX_UNPACKED_BYTES: u64 = 3 * 1024 * 1024 * 1024;

pub fn verify_signature(
    archive: &Path,
    signature_text: &str,
    keys: &[PublicKey],
) -> Result<(), InstallError> {
    match paneflow_minisign::verify(signature_text, keys, || File::open(archive)) {
        Ok(_) => Ok(()),
        Err(error @ (VerifyError::Open(_) | VerifyError::Read(_))) => {
            Err(InstallError::Io(error.to_string()))
        }
        Err(error) => Err(InstallError::Signature(error.to_string())),
    }
}

pub fn sha256_hex(path: &Path) -> io::Result<String> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(buffer.get(..read).unwrap_or_default());
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub fn verify_sha256(path: &Path, expected: &str) -> Result<(), InstallError> {
    let actual = sha256_hex(path).map_err(|error| InstallError::Io(error.to_string()))?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(InstallError::Checksum {
            expected: expected.to_string(),
            actual,
        })
    }
}

pub struct Unpacked {
    pub dir: PathBuf,
    pub manifest: RuntimeManifest,
}

pub fn unpack(
    archive: &Path,
    staging: &Path,
    version: &str,
    target: &str,
    host_binary: &str,
) -> Result<Unpacked, InstallError> {
    let stem = archive_stem(version, target);
    let file = File::open(archive).map_err(|error| InstallError::Io(error.to_string()))?;
    let decoder = ruzstd::decoding::StreamingDecoder::new(BufReader::new(file))
        .map_err(|error| InstallError::Archive(format!("not a zstd stream: {error}")))?;
    let mut tar = tar::Archive::new(decoder);
    tar.set_preserve_permissions(false);
    tar.set_unpack_xattrs(false);
    let entries = tar
        .entries()
        .map_err(|error| InstallError::Archive(error.to_string()))?;
    let mut unpacked_bytes: u64 = 0;
    for entry in entries {
        let mut entry = entry.map_err(|error| InstallError::Archive(error.to_string()))?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            return Err(InstallError::Archive(format!(
                "the archive holds an entry of type {kind:?}, which a runtime never carries"
            )));
        }
        let path = entry
            .path()
            .map_err(|error| InstallError::Archive(error.to_string()))?
            .into_owned();
        if !inside(&path, &stem) {
            return Err(InstallError::Archive(format!(
                "the archive entry {} is outside {stem}/",
                path.display()
            )));
        }
        unpacked_bytes = unpacked_bytes.saturating_add(entry.header().size().unwrap_or(0));
        if unpacked_bytes > MAX_UNPACKED_BYTES {
            return Err(InstallError::Archive(format!(
                "the archive unpacks to more than {} MiB",
                MAX_UNPACKED_BYTES / 1024 / 1024
            )));
        }
        let unpacked = entry
            .unpack_in(staging)
            .map_err(|error| InstallError::Archive(error.to_string()))?;
        if !unpacked {
            return Err(InstallError::Archive(format!(
                "the archive entry {} escapes the staging directory",
                path.display()
            )));
        }
    }
    let dir = staging.join(&stem);
    let manifest = read_manifest(&dir).map_err(InstallError::Manifest)?;
    validate(&manifest, version, target, host_binary)?;
    let binary = dir.join(crate::manifest::host_executable_path_for(
        host_binary,
        target,
    ));
    if !binary.is_file() {
        return Err(InstallError::Manifest(format!(
            "the runtime has no {}",
            binary.display()
        )));
    }
    mark_executable(&binary)?;
    Ok(Unpacked { dir, manifest })
}

fn inside(path: &Path, stem: &str) -> bool {
    let mut components = path.components();
    let first = matches!(components.next(), Some(Component::Normal(name)) if name == stem);
    first && components.all(|component| matches!(component, Component::Normal(_)))
}

pub fn validate(
    manifest: &RuntimeManifest,
    version: &str,
    target: &str,
    host_binary: &str,
) -> Result<(), InstallError> {
    let wrong = |what: String| Err(InstallError::Manifest(what));
    if manifest.schema != MANIFEST_SCHEMA {
        return wrong(format!("unknown manifest schema {}", manifest.schema));
    }
    if manifest.runtime_version != version {
        return wrong(format!(
            "the archive holds runtime {} where {version} was offered",
            manifest.runtime_version
        ));
    }
    if manifest.target != target {
        return wrong(format!(
            "the archive is built for {} and this machine needs {target}",
            manifest.target
        ));
    }
    if manifest.host_binary != host_binary {
        return wrong(format!(
            "the archive starts {} instead of {host_binary}",
            manifest.host_binary
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn mark_executable(path: &Path) -> Result<(), InstallError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| InstallError::Io(error.to_string()))
}

#[cfg(not(unix))]
fn mark_executable(_path: &Path) -> Result<(), InstallError> {
    Ok(())
}
