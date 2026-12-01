use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use paneflow_browser_proto::PROTOCOL_VERSION;
use paneflow_browser_runtime::{
    CURRENT_TARGET, DEFAULT_FEED_URL, FEED_ENV, Fetch, FetchError, InstallError, Installer, Offer,
    Progress, PublicKey, Store, UpdateOutcome, discover,
};

const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(60);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    LookingUp,
    Offered(Offer),
    Unavailable(String),
    Downloading {
        offer: Offer,
        progress: Progress,
    },
    Installing(Offer),
    Failed {
        offer: Option<Offer>,
        message: String,
    },
    Installed(String),
}

impl Phase {
    pub(crate) fn busy(&self) -> bool {
        matches!(
            self,
            Self::LookingUp | Self::Downloading { .. } | Self::Installing(_)
        )
    }
}

struct Shared {
    phase: Mutex<Phase>,
    cancel: AtomicBool,
    installing: Mutex<()>,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        phase: Mutex::new(Phase::Idle),
        cancel: AtomicBool::new(false),
        installing: Mutex::new(()),
    })
}

pub(crate) fn set(phase: Phase) {
    *shared()
        .phase
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = phase;
}

pub(crate) fn phase() -> Phase {
    shared()
        .phase
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) struct HttpFetch;

impl Fetch for HttpFetch {
    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>, FetchError> {
        if !crate::update::checker::is_allowed_download_url(url) {
            return Err(FetchError(format!(
                "{url} is not a Paneflow release address"
            )));
        }
        let response = crate::update::verified_download::get_following_redirects(
            url,
            crate::update::verified_download::ASSET_TRANSFER.http,
            crate::update::checker::is_allowed_redirect_target,
        )
        .map_err(|error| FetchError(format!("{url}: {error:#}")))?;
        if !response.status().is_success() {
            return Err(FetchError(format!(
                "{url} answered HTTP {}",
                response.status()
            )));
        }
        Ok(Box::new(response.into_body().into_reader()))
    }
}

pub(crate) fn feed_url() -> String {
    match std::env::var(FEED_ENV) {
        Ok(url) if crate::update::checker::is_allowed_download_url(&url) => url,
        Ok(url) => {
            log::warn!(
                "browser runtime: ignoring {FEED_ENV}={url:?} (it must be https to a release host, or loopback)"
            );
            DEFAULT_FEED_URL.to_string()
        }
        Err(_) => DEFAULT_FEED_URL.to_string(),
    }
}

fn keys() -> Vec<PublicKey> {
    crate::update::signature::embedded_public_keys()
}

fn store() -> Option<Store> {
    crate::browser_control::runtime()
        .ok()
        .and_then(|runtime| runtime.client.runtime_store().cloned())
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(work) {
        log::warn!("browser runtime: cannot start {name}: {error}");
        set(Phase::Failed {
            offer: None,
            message: format!("Paneflow could not start the download: {error}"),
        });
    }
}

pub(crate) fn look_up() {
    {
        let mut phase = shared()
            .phase
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !matches!(
            *phase,
            Phase::Idle
                | Phase::Unavailable(_)
                | Phase::Failed { offer: None, .. }
                | Phase::Installed(_)
        ) {
            return;
        }
        *phase = Phase::LookingUp;
    }
    spawn("browser-runtime-lookup", || {
        let rejected = store()
            .map(|store| store.state().rejected)
            .unwrap_or_default();
        set(look_up_now(&HttpFetch, &feed_url(), &keys(), &rejected));
    });
}

pub(crate) fn look_up_now(
    fetch: &dyn Fetch,
    feed: &str,
    keys: &[PublicKey],
    rejected: &[String],
) -> Phase {
    match discover(
        fetch,
        feed,
        keys,
        PROTOCOL_VERSION,
        CURRENT_TARGET,
        rejected,
    ) {
        Ok(discovery) => match discovery.offer {
            Some(offer) => Phase::Offered(offer),
            None => Phase::Unavailable(match discovery.skipped.first() {
                Some(skipped) => format!(
                    "the newest browser runtime, {}, cannot be used here: {}",
                    skipped.version, skipped.reason
                ),
                None => "no browser runtime is published yet".to_string(),
            }),
        },
        Err(error) => Phase::Failed {
            offer: None,
            message: format!("Paneflow could not reach its release feed: {error}"),
        },
    }
}

pub(crate) fn install(offer: Offer) {
    {
        let mut phase = shared()
            .phase
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if phase.busy() {
            return;
        }
        *phase = Phase::Downloading {
            offer: offer.clone(),
            progress: Progress {
                downloaded: 0,
                total: offer.bytes,
            },
        };
    }
    shared().cancel.store(false, Ordering::SeqCst);
    spawn("browser-runtime-install", move || {
        let Some(store) = store() else {
            set(Phase::Failed {
                offer: Some(offer),
                message: "this build starts a development browser host, not a downloaded runtime"
                    .to_string(),
            });
            return;
        };
        let keys = keys();
        let installer = Installer {
            fetch: &HttpFetch,
            keys: &keys,
            store: &store,
            protocol: PROTOCOL_VERSION,
        };
        let _installing = shared()
            .installing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        set(install_now(&installer, offer, &shared().cancel));
    });
}

pub(crate) fn install_now(installer: &Installer<'_>, offer: Offer, cancel: &AtomicBool) -> Phase {
    let downloading = offer.clone();
    let mut last_reported = 0u64;
    let result = installer.install(&offer, cancel, &mut |progress| {
        if progress.downloaded == progress.total
            || progress.downloaded.saturating_sub(last_reported) >= 1024 * 1024
        {
            last_reported = progress.downloaded;
            let phase = if progress.downloaded == progress.total {
                Phase::Installing(downloading.clone())
            } else {
                Phase::Downloading {
                    offer: downloading.clone(),
                    progress,
                }
            };
            set(phase);
        }
    });
    match result {
        Ok(_) => Phase::Installed(offer.version),
        Err(error) => Phase::Failed {
            message: failure_message(&error),
            offer: Some(offer),
        },
    }
}

fn failure_message(error: &InstallError) -> String {
    match error {
        InstallError::Cancelled => "Download cancelled. Nothing was installed.".to_string(),
        InstallError::Network(_) => format!("Download interrupted. Retry? ({error})"),
        InstallError::Signature(_) | InstallError::Checksum { .. } => {
            format!("Paneflow refused the download and deleted it: {error}. Nothing was unpacked.")
        }
        _ => format!("The browser engine was not installed: {error}"),
    }
}

pub(crate) fn cancel() {
    shared().cancel.store(true, Ordering::SeqCst);
}

pub(crate) fn retry() {
    let offer = match phase() {
        Phase::Failed {
            offer: Some(offer), ..
        } => offer,
        _ => {
            set(Phase::Idle);
            look_up();
            return;
        }
    };
    install(offer);
}

pub(crate) fn start_update_checks(store: Store) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let store = Arc::new(store);
    if let Err(error) = std::thread::Builder::new()
        .name("browser-runtime-updates".into())
        .spawn(move || {
            std::thread::sleep(FIRST_UPDATE_CHECK);
            loop {
                if !phase().busy() {
                    check_once(&store);
                }
                std::thread::sleep(UPDATE_CHECK_INTERVAL);
            }
        })
    {
        log::warn!("browser runtime: cannot start the update checks: {error}");
    }
}

fn check_once(store: &Store) {
    let Ok(_installing) = shared().installing.try_lock() else {
        return;
    };
    let keys = keys();
    let installer = Installer {
        fetch: &HttpFetch,
        keys: &keys,
        store,
        protocol: PROTOCOL_VERSION,
    };
    match installer.check_for_update(&feed_url(), CURRENT_TARGET) {
        UpdateOutcome::Staged(version) => log::info!(
            "browser runtime: {version} is downloaded, verified and staged; the browser host uses it when it next starts"
        ),
        UpdateOutcome::Failed(reason) => {
            log::info!(
                "browser runtime: the update check failed, the current runtime stays: {reason}"
            );
        }
        UpdateOutcome::UpToDate { .. } | UpdateOutcome::NotInstalled => {}
    }
}

pub(crate) fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    struct Served {
        base: String,
        files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    }

    fn serve() -> Served {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>> = Arc::default();
        let served = Arc::clone(&files);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                        break;
                    }
                }
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = served.lock().unwrap().get(&path).cloned();
                let mut stream = stream;
                let _ = match body {
                    Some(body) => stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .and_then(|()| stream.write_all(&body)),
                    None => stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    ),
                };
            }
        });
        Served { base, files }
    }

    fn keypair() -> (minisign::KeyPair, PublicKey) {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let text = pair.pk.to_box().unwrap().into_string();
        let public = PublicKey::from_base64(text.lines().nth(1).unwrap()).unwrap();
        (pair, public)
    }

    fn sign(pair: &minisign::KeyPair, data: &[u8]) -> Vec<u8> {
        minisign::sign(
            Some(&pair.pk),
            &pair.sk,
            std::io::Cursor::new(data),
            None,
            None,
        )
        .unwrap()
        .into_string()
        .into_bytes()
    }

    fn archive(version: &str) -> Vec<u8> {
        let stem = paneflow_browser_runtime::archive_stem(version, CURRENT_TARGET);
        let manifest = serde_json::json!({
            "schema": 1,
            "runtime_version": version,
            "target": CURRENT_TARGET,
            "cef_version": "156.0.31+ge603d97+chromium-156.0.8078.100",
            "chromium_version": "156.0.8078.100",
            "cef_archive_sha256": "a6c3",
            "protocol_versions": [PROTOCOL_VERSION],
            "host_binary": "paneflow-browser-host",
        });
        let mut builder = tar::Builder::new(Vec::new());
        for (path, data) in [
            (
                format!("{stem}/runtime.json"),
                serde_json::to_vec(&manifest).unwrap(),
            ),
            (
                format!(
                    "{stem}/paneflow-browser-host{}",
                    std::env::consts::EXE_SUFFIX
                ),
                b"host".to_vec(),
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, path, data.as_slice())
                .unwrap();
        }
        ruzstd::encoding::compress_to_vec(
            builder.into_inner().unwrap().as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        )
    }

    fn publish(
        served: &Served,
        pair: &minisign::KeyPair,
        version: &str,
        archive: &[u8],
        signed: &[u8],
    ) -> String {
        let name = paneflow_browser_runtime::archive_name(version, CURRENT_TARGET);
        let index_name = paneflow_browser_runtime::index_name(version);
        let index = serde_json::to_vec(&serde_json::json!({
            "schema": 1,
            "runtime_version": version,
            "cef_version": "156.0.31+ge603d97+chromium-156.0.8078.100",
            "protocol_versions": [PROTOCOL_VERSION],
            "assets": {CURRENT_TARGET: {
                "name": name,
                "bytes": archive.len(),
                "sha256": paneflow_browser_runtime::sha256_hex(&{
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a");
                    std::fs::write(&path, signed).unwrap();
                    std::mem::forget(dir);
                    path
                }).unwrap(),
            }},
        }))
        .unwrap();
        let mut files = served.files.lock().unwrap();
        files.insert(format!("/{name}"), archive.to_vec());
        files.insert(format!("/{name}.minisig"), sign(pair, signed));
        files.insert(format!("/{index_name}"), index.clone());
        files.insert(format!("/{index_name}.minisig"), sign(pair, &index));
        let asset = |name: &str| serde_json::json!({"name": name, "browser_download_url": format!("{}/{name}", served.base)});
        let feed = serde_json::to_vec(&serde_json::json!([{
            "tag_name": paneflow_browser_runtime::release_tag(version),
            "html_url": format!("{}/releases/{version}", served.base),
            "assets": [asset(&name), asset(&format!("{name}.minisig")), asset(&index_name), asset(&format!("{index_name}.minisig"))],
        }]))
        .unwrap();
        files.insert("/feed".to_string(), feed);
        format!("{}/feed", served.base)
    }

    #[test]
    fn the_window_downloads_verifies_and_installs_a_runtime_over_http() {
        let served = serve();
        let (pair, public) = keypair();
        let bytes = archive("1.0.0");
        let feed = publish(&served, &pair, "1.0.0", &bytes, &bytes);
        let Phase::Offered(offer) =
            look_up_now(&HttpFetch, &feed, std::slice::from_ref(&public), &[])
        else {
            panic!("the feed offers the published runtime");
        };
        assert_eq!(offer.bytes, bytes.len() as u64);
        let home = tempfile::tempdir().unwrap();
        let store = Store::for_home(home.path(), "paneflow-browser-host");
        let keys = [public];
        let installer = Installer {
            fetch: &HttpFetch,
            keys: &keys,
            store: &store,
            protocol: PROTOCOL_VERSION,
        };
        let phase = install_now(&installer, offer, &AtomicBool::new(false));
        assert_eq!(phase, Phase::Installed("1.0.0".to_string()));
        assert!(store.status(PROTOCOL_VERSION).installed().is_some());
    }

    #[test]
    fn a_tampered_download_is_refused_and_the_prompt_says_so() {
        let served = serve();
        let (pair, public) = keypair();
        let bytes = archive("1.0.0");
        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        let feed = publish(&served, &pair, "1.0.0", &tampered, &bytes);
        let Phase::Offered(offer) =
            look_up_now(&HttpFetch, &feed, std::slice::from_ref(&public), &[])
        else {
            panic!("the feed offers the published runtime");
        };
        let home = tempfile::tempdir().unwrap();
        let store = Store::for_home(home.path(), "paneflow-browser-host");
        let keys = [public];
        let installer = Installer {
            fetch: &HttpFetch,
            keys: &keys,
            store: &store,
            protocol: PROTOCOL_VERSION,
        };
        let Phase::Failed { message, offer } =
            install_now(&installer, offer, &AtomicBool::new(false))
        else {
            panic!("a tampered archive is never installed");
        };
        assert!(
            message.contains("refused the download and deleted it"),
            "{message}"
        );
        assert!(message.contains("Nothing was unpacked"), "{message}");
        assert!(offer.is_some(), "the prompt can retry the same runtime");
        assert!(store.status(PROTOCOL_VERSION).installed().is_none());
        assert!(!store.root().join("versions").exists());
        assert_eq!(
            std::fs::read_dir(store.downloads_dir())
                .map(|entries| entries.count())
                .unwrap_or(0),
            0,
            "the partial file is deleted"
        );
    }

    #[test]
    fn an_unreachable_feed_offers_a_retry() {
        let phase = look_up_now(&HttpFetch, "http://127.0.0.1:1/feed", &[], &[]);
        let Phase::Failed {
            offer: None,
            message,
        } = phase
        else {
            panic!("an unreachable feed is a failure the prompt can retry");
        };
        assert!(message.contains("could not reach"), "{message}");
    }
}
