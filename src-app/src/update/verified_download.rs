use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use minisign_verify::PublicKey;
use paneflow_http::StepLimits;

use super::UpdateError;
use super::checker::address_safe_to_show;

const MAX_REDIRECTS: usize = 5;

const COPY_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpTimeouts {
    pub(crate) total: Duration,
    pub(crate) steps: StepLimits,
}

impl HttpTimeouts {
    pub(crate) const fn within(total: Duration) -> Self {
        Self {
            total,
            steps: StepLimits {
                connect: None,
                send_request: None,
                stall: None,
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AssetTransfer {
    pub(crate) http: HttpTimeouts,
    pub(crate) redirect_allowed: fn(&str) -> bool,
}

pub(crate) const ASSET_TRANSFER: AssetTransfer = AssetTransfer {
    http: HttpTimeouts {
        total: Duration::from_secs(15 * 60),
        steps: StepLimits {
            connect: Some(Duration::from_secs(30)),
            send_request: Some(Duration::from_secs(30)),
            stall: Some(Duration::from_secs(60)),
        },
    },
    redirect_allowed: super::checker::is_allowed_redirect_target,
};

pub(crate) fn download_verified_asset(
    asset_url: &str,
    dest: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<()> {
    download_verified_asset_with(
        asset_url,
        dest,
        max_bytes,
        label,
        &ASSET_TRANSFER,
        &super::signature::embedded_public_keys(),
    )
}

pub(crate) fn download_verified_asset_with(
    asset_url: &str,
    dest: &Path,
    max_bytes: u64,
    label: &str,
    transfer: &AssetTransfer,
    keys: &[PublicKey],
) -> Result<()> {
    log::info!("self-update/{label}: downloading {asset_url}");

    let partial = append_suffix(dest, ".partial")?;
    let mut response = get_following_redirects(asset_url, transfer.http, transfer.redirect_allowed)
        .with_context(|| "Could not download update. Try again when online.".to_string())?;
    require_success(
        &response,
        "update file",
        UpdateError::ReleaseAssetMissing {
            url: asset_url.to_string(),
        },
    )?;

    let signature = super::signature::fetch_signature(asset_url, keys, transfer.redirect_allowed)?;

    let stream_result = {
        let reader = response.body_mut().as_reader();
        std::fs::File::create(&partial)
            .with_context(|| format!("create {}", partial.display()))
            .and_then(|mut file| {
                let written = copy_bounded(reader, &mut file, max_bytes, label)?;
                file.sync_all()
                    .with_context(|| format!("flush {label} to disk"))?;
                Ok(written)
            })
    };
    let written = match stream_result {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
    };
    if written > max_bytes {
        let _ = std::fs::remove_file(&partial);
        bail!(
            "Update download exceeded {} MiB - aborting.",
            max_bytes / 1024 / 1024
        );
    }

    if let Err(e) = super::signature::verify_artifact(&partial, &signature, keys) {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }

    std::fs::rename(&partial, dest)
        .with_context(|| format!("rename {} -> {}", partial.display(), dest.display()))?;
    Ok(())
}

pub(crate) fn require_success(
    response: &paneflow_http::Response<paneflow_http::Body>,
    what: &'static str,
    missing: UpdateError,
) -> Result<()> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let status = status.as_u16();
    Err(anyhow::Error::new(if status == 404 {
        missing
    } else {
        UpdateError::HttpStatus { what, status }
    }))
}

fn shown_address(url: &str) -> String {
    address_safe_to_show(url).unwrap_or_else(|| "the server".to_string())
}

pub(crate) fn get_following_redirects(
    url: &str,
    timeouts: HttpTimeouts,
    redirect_allowed: fn(&str) -> bool,
) -> Result<paneflow_http::Response<paneflow_http::Body>> {
    let deadline = Instant::now() + timeouts.total;
    let mut current = url.to_string();
    for hop in 0..=MAX_REDIRECTS {
        let response = paneflow_http::agent_that_returns_every_status(deadline, timeouts.steps)
            .get(&current)
            .header(
                "User-Agent",
                &format!("paneflow/{}", env!("CARGO_PKG_VERSION")),
            )
            .call()?;
        if !response.status().is_redirection() {
            return Ok(response);
        }
        let Some(location) = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
        else {
            return Ok(response);
        };
        if hop == MAX_REDIRECTS {
            return Err(
                anyhow::Error::new(UpdateError::TooManyRedirects).context(format!(
                    "gave up after {MAX_REDIRECTS} redirects from {}",
                    shown_address(url)
                )),
            );
        }
        if !redirect_allowed(location) {
            let from = shown_address(&current);
            let to = address_safe_to_show(location);
            let refusal = format!(
                "refusing a redirect from {from} to {}",
                to.as_deref().unwrap_or("an unusable address")
            );
            return Err(
                anyhow::Error::new(UpdateError::RedirectRefused { from, to }).context(refusal),
            );
        }
        current = location.to_string();
    }
    unreachable!("the redirect loop returns or bails on its last hop")
}

pub(crate) fn copy_bounded(
    mut reader: impl Read,
    writer: &mut impl Write,
    max_bytes: u64,
    label: &str,
) -> Result<u64> {
    let mut buf = vec![0u8; COPY_CHUNK_BYTES];
    let mut written: u64 = 0;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(written),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let Some(limit) = reached_limit(&e) else {
                    return Err(e).with_context(|| format!("stream {label} to disk"));
                };
                let outcome = if limit == paneflow_http::Timeout::Global {
                    "took longer than allowed"
                } else {
                    "stalled"
                };
                return Err(anyhow::Error::new(UpdateError::Timeout)
                    .context(format!("{label} download {outcome}: {e}")));
            }
        };
        writer
            .write_all(&buf[..n])
            .with_context(|| format!("stream {label} to disk"))?;
        written += n as u64;
        if written > max_bytes {
            return Ok(written);
        }
    }
}

fn reached_limit(error: &std::io::Error) -> Option<paneflow_http::Timeout> {
    if error.kind() == std::io::ErrorKind::TimedOut {
        return Some(paneflow_http::Timeout::RecvBody);
    }
    match error.get_ref()?.downcast_ref()? {
        paneflow_http::Error::Timeout(limit) => Some(*limit),
        _ => None,
    }
}

fn append_suffix(path: &Path, suffix: &str) -> Result<PathBuf> {
    let name = path
        .file_name()
        .with_context(|| format!("path has no file name: {}", path.display()))?;
    let mut name = name.to_os_string();
    name.push(suffix);
    Ok(path.with_file_name(name))
}

#[cfg(test)]
#[path = "verified_download_tests.rs"]
pub(crate) mod tests;
