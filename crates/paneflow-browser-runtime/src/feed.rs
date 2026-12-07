use std::io::Read;

use paneflow_minisign::PublicKey;
use semver::Version;
use serde::Deserialize;

use crate::error::FetchError;
use crate::manifest::{MAX_INDEX_BYTES, RELEASE_TAG_PREFIX, ReleaseIndex, index_name};

pub const DEFAULT_FEED_URL: &str =
    "https://api.github.com/repos/arthjean/paneflow/releases?per_page=100";

pub const FEED_ENV: &str = "PANEFLOW_BROWSER_RUNTIME_FEED";

const MAX_FEED_BYTES: u64 = 8 * 1024 * 1024;

const MAX_CANDIDATES: usize = 10;

const MAX_FEED_PAGES: u32 = 10;

pub trait Fetch: Send + Sync {
    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>, FetchError>;
}

#[derive(Debug, Clone, Deserialize)]
struct FeedRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<FeedAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct FeedAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub cef_version: String,
    pub protocol_versions: Vec<u32>,
    pub target: String,
    pub archive_name: String,
    pub archive_url: String,
    pub signature_url: String,
    pub bytes: u64,
    pub sha256: String,
    pub source: String,
}

impl Offer {
    pub fn megabytes(&self) -> u64 {
        self.bytes.div_ceil(1_000_000)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub version: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub offer: Option<Offer>,
    pub skipped: Vec<Skipped>,
}

pub fn read_bounded(fetch: &dyn Fetch, url: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
    let reader = fetch.open(url)?;
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| FetchError(format!("{url}: {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(FetchError(format!("{url} is larger than {limit} bytes")));
    }
    Ok(bytes)
}

pub fn discover(
    fetch: &dyn Fetch,
    feed_url: &str,
    keys: &[PublicKey],
    protocol: u32,
    target: &str,
    rejected: &[String],
) -> Result<Discovery, FetchError> {
    let mut candidates: Vec<(Version, String, FeedRelease)> = Vec::new();
    for page in 1..=MAX_FEED_PAGES {
        let releases = match feed_page(fetch, feed_url, page) {
            Ok(releases) => releases,
            Err(error) if page == 1 => return Err(error),
            Err(error) => {
                log::info!("browser runtime: stopping the feed at page {page}: {error}");
                break;
            }
        };
        if releases.is_empty() {
            break;
        }
        for release in releases {
            if candidates
                .iter()
                .any(|(_, _, known)| known.tag_name == release.tag_name)
            {
                continue;
            }
            if let Some(candidate) = candidate(release) {
                candidates.push(candidate);
            }
        }
        if candidates.len() >= MAX_CANDIDATES {
            break;
        }
    }
    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    let mut skipped = Vec::new();
    for (_, version, release) in candidates.into_iter().take(MAX_CANDIDATES) {
        if rejected.contains(&version) {
            skipped.push(Skipped {
                version,
                reason: "its host failed its handshake here before".to_string(),
            });
            continue;
        }
        match offer_of(fetch, &release, &version, keys, protocol, target) {
            Ok(offer) => {
                return Ok(Discovery {
                    offer: Some(offer),
                    skipped,
                });
            }
            Err(reason) => skipped.push(Skipped { version, reason }),
        }
    }
    Ok(Discovery {
        offer: None,
        skipped,
    })
}

fn feed_page(fetch: &dyn Fetch, feed_url: &str, page: u32) -> Result<Vec<FeedRelease>, FetchError> {
    let url = if page == 1 {
        feed_url.to_string()
    } else {
        let separator = if feed_url.contains('?') { '&' } else { '?' };
        format!("{feed_url}{separator}page={page}")
    };
    let body = read_bounded(fetch, &url, MAX_FEED_BYTES)?;
    serde_json::from_slice(&body)
        .map_err(|error| FetchError(format!("the runtime feed is not a release list: {error}")))
}

fn candidate(release: FeedRelease) -> Option<(Version, String, FeedRelease)> {
    if release.draft || release.prerelease {
        return None;
    }
    let version = release
        .tag_name
        .strip_prefix(RELEASE_TAG_PREFIX)?
        .to_string();
    let parsed = Version::parse(&version).ok()?;
    parsed
        .build
        .is_empty()
        .then_some((parsed, version, release))
}

fn asset_url<'a>(release: &'a FeedRelease, name: &str) -> Option<&'a str> {
    release
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .map(|asset| asset.browser_download_url.as_str())
}

fn offer_of(
    fetch: &dyn Fetch,
    release: &FeedRelease,
    version: &str,
    keys: &[PublicKey],
    protocol: u32,
    target: &str,
) -> Result<Offer, String> {
    let index_asset = index_name(version);
    let index_url =
        asset_url(release, &index_asset).ok_or_else(|| format!("it has no {index_asset}"))?;
    let index_signature_url = asset_url(release, &format!("{index_asset}.minisig"))
        .ok_or_else(|| format!("its {index_asset} is not signed"))?;
    let index_bytes =
        read_bounded(fetch, index_url, MAX_INDEX_BYTES).map_err(|error| error.to_string())?;
    let signature = read_bounded(fetch, index_signature_url, MAX_INDEX_BYTES)
        .map_err(|error| error.to_string())?;
    let signature = String::from_utf8(signature)
        .map_err(|_| format!("the signature of {index_asset} is not text"))?;
    paneflow_minisign::verify_bytes(&index_bytes, &signature, keys)
        .map_err(|error| format!("{index_asset}: {error}"))?;
    let index: ReleaseIndex = serde_json::from_slice(&index_bytes)
        .map_err(|error| format!("{index_asset} is malformed: {error}"))?;
    if index.runtime_version != version {
        return Err(format!(
            "{index_asset} names runtime {}",
            index.runtime_version
        ));
    }
    if !index.speaks(protocol) {
        return Err(format!(
            "it speaks protocol {:?} and this Paneflow needs {protocol}",
            index.protocol_versions
        ));
    }
    let asset = index
        .assets
        .get(target)
        .ok_or_else(|| format!("it has no archive for {target}"))?;
    let archive_url = asset_url(release, &asset.name)
        .ok_or_else(|| format!("its index names {}, which is not attached", asset.name))?;
    let signature_url = asset_url(release, &format!("{}.minisig", asset.name))
        .ok_or_else(|| format!("{} is not signed", asset.name))?;
    let source = if release.html_url.is_empty() {
        archive_url.to_string()
    } else {
        release.html_url.clone()
    };
    Ok(Offer {
        version: version.to_string(),
        cef_version: index.cef_version,
        protocol_versions: index.protocol_versions,
        target: target.to_string(),
        archive_name: asset.name.clone(),
        archive_url: archive_url.to_string(),
        signature_url: signature_url.to_string(),
        bytes: asset.bytes,
        sha256: asset.sha256.clone(),
        source,
    })
}
