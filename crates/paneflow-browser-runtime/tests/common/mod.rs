#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::{Mutex, PoisonError};

use paneflow_browser_runtime::{
    FetchError, IndexAsset, MANIFEST_SCHEMA, PublicKey, ReleaseIndex, RuntimeManifest,
    archive_name, archive_stem, index_name, release_tag,
};
use sha2::{Digest, Sha256};

pub const HOST: &str = "paneflow-browser-host";
pub const TARGET: &str = "x86_64-unknown-linux-gnu";
pub const FEED: &str = "https://feed.test/releases";

pub struct Keys {
    pair: minisign::KeyPair,
    pub public: PublicKey,
}

impl Keys {
    pub fn new() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let text = pair.pk.to_box().unwrap().into_string();
        let public = PublicKey::from_base64(text.lines().nth(1).unwrap()).unwrap();
        Self { pair, public }
    }

    pub fn sign(&self, data: &[u8]) -> String {
        minisign::sign(
            Some(&self.pair.pk),
            &self.pair.sk,
            Cursor::new(data),
            None,
            None,
        )
        .unwrap()
        .into_string()
    }
}

pub fn manifest(version: &str, protocols: &[u32]) -> RuntimeManifest {
    RuntimeManifest {
        schema: MANIFEST_SCHEMA,
        runtime_version: version.to_string(),
        target: TARGET.to_string(),
        cef_version: "156.0.31+ge603d97+chromium-156.0.8078.100".to_string(),
        chromium_version: "156.0.8078.100".to_string(),
        cef_archive_sha256: "a6c3".to_string(),
        protocol_versions: protocols.to_vec(),
        host_binary: HOST.to_string(),
    }
}

pub enum Entry {
    File(String, Vec<u8>),
    Raw(String, Vec<u8>),
}

pub fn archive(version: &str, protocols: &[u32]) -> Vec<u8> {
    let stem = archive_stem(version, TARGET);
    archive_of(vec![
        Entry::File(
            format!("{stem}/runtime.json"),
            serde_json::to_vec(&manifest(version, protocols)).unwrap(),
        ),
        Entry::File(
            format!("{stem}/{HOST}"),
            format!("#!/bin/sh\necho runtime {version}\n").into_bytes(),
        ),
        Entry::File(format!("{stem}/licenses/LICENSE"), b"GPL".to_vec()),
    ])
}

pub fn archive_of(entries: Vec<Entry>) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for entry in entries {
        match entry {
            Entry::File(path, data) => {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder
                    .append_data(&mut header, path, data.as_slice())
                    .unwrap();
            }
            Entry::Raw(path, data) => {
                let mut header = tar::Header::new_old();
                let bytes = path.as_bytes();
                header.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_cksum();
                builder.append(&header, data.as_slice()).unwrap();
            }
        }
    }
    let tar = builder.into_inner().unwrap();
    ruzstd::encoding::compress_to_vec(tar.as_slice(), ruzstd::encoding::CompressionLevel::Fastest)
}

pub fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Default)]
pub struct MemoryFetch {
    pub files: Mutex<HashMap<String, Vec<u8>>>,
    pub truncate: Mutex<HashMap<String, usize>>,
    pub fetched: Mutex<Vec<String>>,
}

impl MemoryFetch {
    pub fn put(&self, url: &str, data: Vec<u8>) {
        self.files.lock().unwrap().insert(url.to_string(), data);
    }

    pub fn fetched(&self) -> Vec<String> {
        self.fetched.lock().unwrap().clone()
    }
}

impl paneflow_browser_runtime::Fetch for MemoryFetch {
    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>, FetchError> {
        self.fetched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(url.to_string());
        let data = self
            .files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .cloned()
            .ok_or_else(|| FetchError(format!("{url}: connection refused")))?;
        let data = match self
            .truncate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
        {
            Some(keep) => data[..*keep].to_vec(),
            None => data,
        };
        Ok(Box::new(Cursor::new(data)))
    }
}

pub struct Published {
    pub version: String,
    pub archive: Vec<u8>,
    pub archive_url: String,
}

pub fn asset_url(version: &str, name: &str) -> String {
    format!("https://downloads.test/{}/{name}", release_tag(version))
}

pub fn publish(
    fetch: &MemoryFetch,
    keys: &Keys,
    releases: &mut Vec<serde_json::Value>,
    version: &str,
    protocols: &[u32],
    archive: Vec<u8>,
) -> Published {
    let name = archive_name(version, TARGET);
    let index = ReleaseIndex {
        schema: MANIFEST_SCHEMA,
        runtime_version: version.to_string(),
        cef_version: "156.0.31+ge603d97+chromium-156.0.8078.100".to_string(),
        protocol_versions: protocols.to_vec(),
        assets: [(
            TARGET.to_string(),
            IndexAsset {
                name: name.clone(),
                bytes: archive.len() as u64,
                sha256: sha256(&archive),
            },
        )]
        .into_iter()
        .collect(),
    };
    let index_bytes = serde_json::to_vec(&index).unwrap();
    let index_asset = index_name(version);
    let archive_url = asset_url(version, &name);
    fetch.put(&archive_url, archive.clone());
    fetch.put(
        &format!("{archive_url}.minisig"),
        keys.sign(&archive).into_bytes(),
    );
    fetch.put(&asset_url(version, &index_asset), index_bytes.clone());
    fetch.put(
        &asset_url(version, &format!("{index_asset}.minisig")),
        keys.sign(&index_bytes).into_bytes(),
    );
    let asset = |name: &str| serde_json::json!({"name": name, "browser_download_url": asset_url(version, name)});
    releases.push(serde_json::json!({
        "tag_name": release_tag(version),
        "draft": false,
        "prerelease": false,
        "html_url": format!("https://github.com/arthjean/paneflow/releases/tag/{}", release_tag(version)),
        "assets": [
            asset(&name),
            asset(&format!("{name}.minisig")),
            asset(&index_asset),
            asset(&format!("{index_asset}.minisig")),
        ],
    }));
    fetch.put(FEED, serde_json::to_vec(releases).unwrap());
    Published {
        version: version.to_string(),
        archive,
        archive_url,
    }
}
