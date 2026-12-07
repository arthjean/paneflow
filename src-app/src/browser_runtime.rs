use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use paneflow_browser_proto::PROTOCOL_VERSION;
use paneflow_browser_runtime::{
    CURRENT_TARGET, DEFAULT_FEED_URL, FEED_ENV, Fetch, FetchError, InstallError, Installer, Offer,
    Progress, PublicKey, RuntimeSource, SYSTEM_RUNTIME_DIR, Store, UpdateOutcome, discover,
};
use paneflow_packagekit::{Manager, PackageKit, PackageManager, PackageOffer};

const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(60);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const COMMAND_WATCH: Duration = Duration::from_secs(2);

pub(crate) const SYSTEM_RUNTIME_ENV: &str = "PANEFLOW_BROWSER_SYSTEM_RUNTIME";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SystemOffer {
    pub(crate) offer: Offer,
    pub(crate) package: PackageOffer,
    pub(crate) manager: Manager,
}

impl SystemOffer {
    pub(crate) fn megabytes(&self) -> u64 {
        megabytes(self.package.bytes.unwrap_or(self.offer.bytes))
    }

    pub(crate) fn name(&self) -> &str {
        &self.package.package.name
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Update {
    Idle,
    Offered(SystemOffer),
    Command {
        version: String,
        command: String,
    },
    Installing {
        offer: SystemOffer,
        percent: Option<u32>,
    },
    Failed {
        offer: SystemOffer,
        message: String,
    },
    Installed(String),
    Dismissed,
}

pub(crate) fn package_manager() -> Option<Manager> {
    use crate::update::install_method::{InstallMethod, PackageManager as Detected};
    static DETECTED: OnceLock<Option<Manager>> = OnceLock::new();
    *DETECTED.get_or_init(|| match crate::update::install_method::detect() {
        InstallMethod::SystemPackage {
            manager: Detected::Apt,
        } => Some(Manager::Apt),
        InstallMethod::SystemPackage {
            manager: Detected::Dnf,
        } => Some(Manager::Dnf),
        InstallMethod::SystemPackage {
            manager: Detected::Zypper,
        } => Some(Manager::Zypper),
        _ => None,
    })
}

pub(crate) fn system_runtime_dir() -> Option<PathBuf> {
    system_runtime_dir_with(
        package_manager(),
        std::env::var_os(SYSTEM_RUNTIME_ENV),
        cfg!(debug_assertions),
    )
}

pub(crate) fn system_runtime_dir_with(
    manager: Option<Manager>,
    override_dir: Option<std::ffi::OsString>,
    debug_build: bool,
) -> Option<PathBuf> {
    if debug_build && let Some(dir) = override_dir.filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    manager.map(|_| PathBuf::from(SYSTEM_RUNTIME_DIR))
}

fn system_manager() -> Manager {
    package_manager().unwrap_or(Manager::Apt)
}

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
    PackageOffered(SystemOffer),
    PackageInstalling {
        offer: SystemOffer,
        percent: Option<u32>,
    },
    Command {
        offer: Offer,
        command: String,
        repository: String,
    },
}

impl Phase {
    pub(crate) fn busy(&self) -> bool {
        matches!(
            self,
            Self::LookingUp
                | Self::Downloading { .. }
                | Self::Installing(_)
                | Self::PackageInstalling { .. }
        )
    }
}

struct Shared {
    phase: Mutex<Phase>,
    update: Mutex<Update>,
    cancel: AtomicBool,
    installing: Mutex<()>,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        phase: Mutex::new(Phase::Idle),
        update: Mutex::new(Update::Idle),
        cancel: AtomicBool::new(false),
        installing: Mutex::new(()),
    })
}

pub(crate) fn update() -> Update {
    shared()
        .update
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) fn set_update(update: Update) {
    *shared()
        .update
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = update;
    crate::browser::router::runtime_update_changed();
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
        let store = store();
        let rejected = store
            .as_ref()
            .map(|store| store.state().rejected)
            .unwrap_or_default();
        let phase = look_up_now(&HttpFetch, &feed_url(), &keys(), &rejected);
        let phase = match (phase, store.as_ref()) {
            (Phase::Offered(offer), Some(store)) if store.source() == RuntimeSource::System => {
                package_phase(offer, connect, store, system_manager())
            }
            (phase, _) => phase,
        };
        let watch = matches!(phase, Phase::Command { .. });
        set(phase);
        if watch && let Some(store) = store {
            watch_for_package(&store);
        }
    });
}

fn connect() -> Result<Box<dyn PackageManager>, paneflow_packagekit::Error> {
    PackageKit::connect().map(|manager| Box::new(manager) as Box<dyn PackageManager>)
}

pub(crate) fn package_phase(
    offer: Offer,
    connect: impl FnOnce() -> Result<Box<dyn PackageManager>, paneflow_packagekit::Error>,
    store: &Store,
    manager: Manager,
) -> Phase {
    let packages = match connect() {
        Ok(packages) => packages,
        Err(paneflow_packagekit::Error::Unavailable(reason)) => {
            log::info!("browser runtime: {reason}; showing the install command instead");
            return Phase::Command {
                command: manager.install_command(&offer.version),
                repository: manager.repository().to_string(),
                offer,
            };
        }
        Err(error) => {
            return Phase::Failed {
                offer: None,
                message: format!("Paneflow could not reach the system's package manager: {error}"),
            };
        }
    };
    let state = store.effective_state(PROTOCOL_VERSION);
    let keep: Vec<String> = state.current.into_iter().chain(state.previous).collect();
    match paneflow_packagekit::find(
        packages.as_ref(),
        &offer.version,
        &store.installed_versions(),
        &keep,
    ) {
        Ok(package) => Phase::PackageOffered(SystemOffer {
            offer,
            package,
            manager,
        }),
        Err(paneflow_packagekit::Error::NotFound(name)) => Phase::Unavailable(format!(
            "{name} is not in Paneflow's package repository yet, {}",
            manager.repository()
        )),
        Err(error) => Phase::Failed {
            offer: None,
            message: format!("Paneflow could not look up the browser engine package: {error}"),
        },
    }
}

fn watch_for_package(store: &Store) {
    loop {
        std::thread::sleep(COMMAND_WATCH);
        if !matches!(phase(), Phase::Command { .. }) {
            return;
        }
        if let Some(runtime) = store.status(PROTOCOL_VERSION).installed() {
            set(Phase::Installed(runtime.version.clone()));
            return;
        }
    }
}

pub(crate) fn install_package(offer: SystemOffer) {
    {
        let mut phase = shared()
            .phase
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if phase.busy() {
            return;
        }
        *phase = Phase::PackageInstalling {
            offer: offer.clone(),
            percent: None,
        };
    }
    shared().cancel.store(false, Ordering::SeqCst);
    spawn("browser-runtime-package", move || {
        let _installing = shared()
            .installing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let installing = offer.clone();
        let result = install_package_now(connect, &offer, &shared().cancel, &mut |percent| {
            set(Phase::PackageInstalling {
                offer: installing.clone(),
                percent: Some(percent),
            });
        });
        set(match result {
            Ok(()) => Phase::Installed(offer.offer.version),
            Err(message) => Phase::Failed {
                offer: None,
                message,
            },
        });
    });
}

pub(crate) fn install_package_now(
    connect: impl FnOnce() -> Result<Box<dyn PackageManager>, paneflow_packagekit::Error>,
    offer: &SystemOffer,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32),
) -> Result<(), String> {
    let packages = connect().map_err(|error| package_failure(&error))?;
    paneflow_packagekit::install_runtime(packages.as_ref(), &offer.package, cancel, progress)
        .map_err(|error| package_failure(&error))
}

fn package_failure(error: &paneflow_packagekit::Error) -> String {
    match error {
        paneflow_packagekit::Error::NotAuthorized => {
            "The system did not authorize the installation. Nothing was installed.".to_string()
        }
        paneflow_packagekit::Error::Cancelled => {
            "Installation cancelled. Nothing was installed.".to_string()
        }
        _ => format!("The browser engine was not installed: {error}"),
    }
}

pub(crate) fn install_update(offer: SystemOffer) {
    if matches!(update(), Update::Installing { .. }) {
        return;
    }
    set_update(Update::Installing {
        offer: offer.clone(),
        percent: None,
    });
    shared().cancel.store(false, Ordering::SeqCst);
    spawn("browser-runtime-update", move || {
        let _installing = shared()
            .installing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let installing = offer.clone();
        let result = install_package_now(connect, &offer, &shared().cancel, &mut |percent| {
            set_update(Update::Installing {
                offer: installing.clone(),
                percent: Some(percent),
            });
        });
        set_update(match result {
            Ok(()) => Update::Installed(offer.offer.version.clone()),
            Err(message) => Update::Failed { offer, message },
        });
    });
}

pub(crate) fn dismiss_update() {
    set_update(Update::Dismissed);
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
            trust: paneflow_browser_runtime::platform_trust(),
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
    if store.source() == RuntimeSource::System {
        if matches!(update(), Update::Idle | Update::Failed { .. }) {
            let update = check_package_update(
                &HttpFetch,
                &feed_url(),
                &keys(),
                store,
                connect,
                system_manager(),
            );
            if update != Update::Idle {
                set_update(update);
            }
        }
        return;
    }
    let keys = keys();
    let installer = Installer {
        fetch: &HttpFetch,
        keys: &keys,
        store,
        protocol: PROTOCOL_VERSION,
        trust: paneflow_browser_runtime::platform_trust(),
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

pub(crate) fn check_package_update(
    fetch: &dyn Fetch,
    feed: &str,
    keys: &[PublicKey],
    store: &Store,
    connect: impl FnOnce() -> Result<Box<dyn PackageManager>, paneflow_packagekit::Error>,
    manager: Manager,
) -> Update {
    let state = store.effective_state(PROTOCOL_VERSION);
    let Some(current) = state.current else {
        return Update::Idle;
    };
    let offer = match discover(
        fetch,
        feed,
        keys,
        PROTOCOL_VERSION,
        CURRENT_TARGET,
        &state.rejected,
    ) {
        Ok(discovery) => match discovery.offer {
            Some(offer) => offer,
            None => return Update::Idle,
        },
        Err(error) => {
            log::info!("browser runtime: the update check failed: {error}");
            return Update::Idle;
        }
    };
    let newer = matches!(
        (
            semver::Version::parse(&offer.version),
            semver::Version::parse(&current),
        ),
        (Ok(offered), Ok(current)) if offered > current
    );
    if !newer || store.installed_versions().contains(&offer.version) {
        return Update::Idle;
    }
    match package_phase(offer, connect, store, manager) {
        Phase::PackageOffered(offer) => Update::Offered(offer),
        Phase::Command { offer, command, .. } => Update::Command {
            version: offer.version,
            command,
        },
        other => {
            log::info!("browser runtime: no update is offered: {other:?}");
            Update::Idle
        }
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
        let mut entries = vec![
            (
                format!("{stem}/runtime.json"),
                serde_json::to_vec(&manifest).unwrap(),
            ),
            (
                format!(
                    "{stem}/{}",
                    paneflow_browser_runtime::host_executable_path("paneflow-browser-host")
                ),
                b"host".to_vec(),
            ),
        ];
        if cfg!(windows) {
            entries.push((
                format!("{stem}/paneflow-browser-host.dll"),
                b"engine".to_vec(),
            ));
        }
        for (path, data) in entries {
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
            trust: &paneflow_browser_runtime::MinisignOnly,
        };
        let phase = install_now(&installer, offer, &AtomicBool::new(false));
        assert_eq!(phase, Phase::Installed("1.0.0".to_string()));
        assert!(store.status(PROTOCOL_VERSION).installed().is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn on_macos_a_signed_download_without_paneflow_s_code_signature_is_refused_and_nothing_is_placed()
     {
        let served = serve();
        let (pair, public) = keypair();
        let bytes = archive("1.0.0");
        let feed = publish(&served, &pair, "1.0.0", &bytes, &bytes);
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
            trust: paneflow_browser_runtime::platform_trust(),
        };
        let Phase::Failed { message, .. } = install_now(&installer, offer, &AtomicBool::new(false))
        else {
            panic!("an archive without Paneflow's code signature was installed");
        };
        assert!(message.contains("trust check"), "{message}");
        assert!(store.status(PROTOCOL_VERSION).installed().is_none());
        assert!(store.installed_versions().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_a_signed_download_without_paneflow_s_authenticode_signature_is_refused_and_nothing_is_placed()
     {
        let served = serve();
        let (pair, public) = keypair();
        let bytes = archive("1.0.0");
        let feed = publish(&served, &pair, "1.0.0", &bytes, &bytes);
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
            trust: paneflow_browser_runtime::platform_trust(),
        };
        let Phase::Failed { message, .. } = install_now(&installer, offer, &AtomicBool::new(false))
        else {
            panic!("an archive without Paneflow's Authenticode signature was installed");
        };
        assert!(message.contains("trust check"), "{message}");
        assert!(message.contains("paneflow-browser-host"), "{message}");
        assert!(store.status(PROTOCOL_VERSION).installed().is_none());
        assert!(store.installed_versions().is_empty());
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
            trust: paneflow_browser_runtime::platform_trust(),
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

    struct FakePackages {
        available: Vec<String>,
        installed: Mutex<Vec<String>>,
        refuse: bool,
    }

    impl FakePackages {
        fn with(available: &[&str]) -> Self {
            Self {
                available: available.iter().map(|name| name.to_string()).collect(),
                installed: Mutex::default(),
                refuse: false,
            }
        }

        fn package(name: &str, installed: bool) -> paneflow_packagekit::Package {
            let version = name.trim_start_matches("paneflow-browser-runtime-");
            paneflow_packagekit::Package::from_id(
                &format!("{name};{version};amd64;paneflow"),
                installed,
            )
            .unwrap()
        }
    }

    impl PackageManager for FakePackages {
        fn refresh(&self) -> Result<(), paneflow_packagekit::Error> {
            Ok(())
        }

        fn resolve(
            &self,
            names: &[String],
        ) -> Result<Vec<paneflow_packagekit::Package>, paneflow_packagekit::Error> {
            let installed = self.installed.lock().unwrap();
            Ok(names
                .iter()
                .filter(|name| self.available.contains(name) || installed.contains(name))
                .map(|name| Self::package(name, installed.contains(name)))
                .collect())
        }

        fn download_size(
            &self,
            _package: &paneflow_packagekit::Package,
        ) -> Result<Option<u64>, paneflow_packagekit::Error> {
            Ok(Some(137_117_148))
        }

        fn install(
            &self,
            packages: &[paneflow_packagekit::Package],
            _cancel: &AtomicBool,
            progress: &mut dyn FnMut(u32),
        ) -> Result<(), paneflow_packagekit::Error> {
            if self.refuse {
                return Err(paneflow_packagekit::Error::NotAuthorized);
            }
            progress(100);
            self.installed
                .lock()
                .unwrap()
                .extend(packages.iter().map(|package| package.name.clone()));
            Ok(())
        }

        fn remove(
            &self,
            packages: &[paneflow_packagekit::Package],
        ) -> Result<(), paneflow_packagekit::Error> {
            self.installed
                .lock()
                .unwrap()
                .retain(|name| !packages.iter().any(|package| &package.name == name));
            Ok(())
        }
    }

    fn connected(
        packages: FakePackages,
    ) -> impl FnOnce() -> Result<Box<dyn PackageManager>, paneflow_packagekit::Error> {
        move || Ok(Box::new(packages) as Box<dyn PackageManager>)
    }

    fn packaged(versions: &std::path::Path, version: &str) {
        let dir = versions.join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": 1,
                "runtime_version": version,
                "target": CURRENT_TARGET,
                "cef_version": "156.0.31+ge603d97+chromium-156.0.8078.100",
                "chromium_version": "156.0.8078.100",
                "cef_archive_sha256": "a6c3",
                "protocol_versions": [PROTOCOL_VERSION],
                "host_binary": "paneflow-browser-host",
            }))
            .unwrap(),
        )
        .unwrap();
        let binary = dir.join(paneflow_browser_runtime::host_executable_path(
            "paneflow-browser-host",
        ));
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(binary, b"host").unwrap();
    }

    fn offered(
        served: &Served,
        pair: &minisign::KeyPair,
        public: &PublicKey,
        version: &str,
    ) -> (Offer, String) {
        let bytes = archive(version);
        let feed = publish(served, pair, version, &bytes, &bytes);
        let Phase::Offered(offer) =
            look_up_now(&HttpFetch, &feed, std::slice::from_ref(public), &[])
        else {
            panic!("the feed offers the published runtime");
        };
        (offer, feed)
    }

    #[test]
    fn a_system_package_installation_offers_the_runtime_package_and_asks_for_confirmation() {
        let served = serve();
        let (pair, public) = keypair();
        let (offer, _) = offered(&served, &pair, &public, "1.0.0");
        let home = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let store = Store::system(
            home.path(),
            packages.path().to_path_buf(),
            "paneflow-browser-host",
        );
        let phase = package_phase(
            offer,
            connected(FakePackages::with(&["paneflow-browser-runtime-1.0.0"])),
            &store,
            Manager::Apt,
        );
        let Phase::PackageOffered(system) = &phase else {
            panic!("a reachable PackageKit offers the package: {phase:?}");
        };
        assert_eq!(system.name(), "paneflow-browser-runtime-1.0.0");
        let (title, body) = crate::browser::install::install_copy(&phase);
        assert_eq!(title, "Install the browser engine");
        for expected in [
            "paneflow-browser-runtime-1.0.0",
            "138 MB",
            "https://pkg.paneflow.dev/apt",
            "administrator's confirmation",
            "Nothing is installed until you choose Install",
        ] {
            assert!(body.contains(expected), "{expected}: {body}");
        }

        let mut seen = Vec::new();
        install_package_now(
            connected(FakePackages::with(&["paneflow-browser-runtime-1.0.0"])),
            system,
            &AtomicBool::new(false),
            &mut |percent| seen.push(percent),
        )
        .unwrap();
        assert_eq!(seen, [100]);
    }

    #[test]
    fn a_refused_confirmation_installs_nothing_and_the_prompt_says_so() {
        let served = serve();
        let (pair, public) = keypair();
        let (offer, _) = offered(&served, &pair, &public, "1.0.0");
        let home = tempfile::tempdir().unwrap();
        let store = Store::system(
            home.path(),
            home.path().join("none"),
            "paneflow-browser-host",
        );
        let Phase::PackageOffered(system) = package_phase(
            offer,
            connected(FakePackages::with(&["paneflow-browser-runtime-1.0.0"])),
            &store,
            Manager::Dnf,
        ) else {
            panic!("the package is offered");
        };
        let refusing = FakePackages {
            refuse: true,
            ..FakePackages::with(&["paneflow-browser-runtime-1.0.0"])
        };
        let message = install_package_now(
            connected(refusing),
            &system,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(
            message,
            "The system did not authorize the installation. Nothing was installed."
        );
    }

    #[test]
    fn without_packagekit_the_prompt_names_the_exact_package_command() {
        let served = serve();
        let (pair, public) = keypair();
        let (offer, _) = offered(&served, &pair, &public, "1.0.0");
        let home = tempfile::tempdir().unwrap();
        let store = Store::system(
            home.path(),
            home.path().join("none"),
            "paneflow-browser-host",
        );
        let phase = package_phase(
            offer,
            || {
                Err(paneflow_packagekit::Error::Unavailable(
                    "no daemon".to_string(),
                ))
            },
            &store,
            Manager::Zypper,
        );
        let Phase::Command { command, .. } = &phase else {
            panic!("no PackageKit shows the command: {phase:?}");
        };
        assert_eq!(
            command,
            "sudo zypper install paneflow-browser-runtime-1.0.0"
        );
        let (_, body) = crate::browser::install::install_copy(&phase);
        assert!(
            body.contains("`sudo zypper install paneflow-browser-runtime-1.0.0`"),
            "{body}"
        );
        assert!(body.contains("Paneflow notices the installation"), "{body}");
    }

    #[test]
    fn a_package_missing_from_the_repository_is_named_without_installing_anything() {
        let served = serve();
        let (pair, public) = keypair();
        let (offer, _) = offered(&served, &pair, &public, "1.0.0");
        let home = tempfile::tempdir().unwrap();
        let store = Store::system(
            home.path(),
            home.path().join("none"),
            "paneflow-browser-host",
        );
        let phase = package_phase(
            offer,
            connected(FakePackages::with(&[])),
            &store,
            Manager::Apt,
        );
        let Phase::Unavailable(message) = phase else {
            panic!("a missing package is unavailable");
        };
        assert!(
            message
                .contains("paneflow-browser-runtime-1.0.0 is not in Paneflow's package repository"),
            "{message}"
        );
    }

    #[test]
    fn a_newer_packaged_version_is_offered_as_an_update_and_the_current_one_is_kept() {
        let served = serve();
        let (pair, public) = keypair();
        let (_, feed) = offered(&served, &pair, &public, "1.1.0");
        let home = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let store = Store::system(
            home.path(),
            packages.path().to_path_buf(),
            "paneflow-browser-host",
        );
        let keys = [public];

        let none = check_package_update(
            &HttpFetch,
            &feed,
            &keys,
            &store,
            connected(FakePackages::with(&["paneflow-browser-runtime-1.1.0"])),
            Manager::Apt,
        );
        assert_eq!(
            none,
            Update::Idle,
            "nothing is offered before a version runs"
        );

        packaged(packages.path(), "1.0.0");
        let fake = FakePackages::with(&["paneflow-browser-runtime-1.1.0"]);
        fake.installed
            .lock()
            .unwrap()
            .push("paneflow-browser-runtime-1.0.0".to_string());
        let update = check_package_update(
            &HttpFetch,
            &feed,
            &keys,
            &store,
            connected(fake),
            Manager::Apt,
        );
        let Update::Offered(system) = &update else {
            panic!("a newer packaged version is offered: {update:?}");
        };
        assert_eq!(system.offer.version, "1.1.0");
        assert!(
            system.package.unused.is_empty(),
            "the version in use is kept"
        );
        let text = crate::browser::install::update_copy(&update).unwrap();
        assert!(text.contains("Browser engine 1.1.0 is available"), "{text}");
        assert!(text.contains("administrator's confirmation"), "{text}");

        packaged(packages.path(), "1.1.0");
        let installed = check_package_update(
            &HttpFetch,
            &feed,
            &keys,
            &store,
            connected(FakePackages::with(&[])),
            Manager::Apt,
        );
        assert_eq!(
            installed,
            Update::Idle,
            "an installed version is not offered again"
        );
    }

    #[test]
    fn an_update_during_a_packaged_trial_keeps_the_version_the_trial_falls_back_to() {
        let served = serve();
        let (pair, public) = keypair();
        let (_, feed) = offered(&served, &pair, &public, "1.2.0");
        let home = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let store = Store::system(
            home.path(),
            packages.path().to_path_buf(),
            "paneflow-browser-host",
        );
        packaged(packages.path(), "1.0.0");
        let first = store.prepare_launch(PROTOCOL_VERSION).unwrap();
        store.confirm(&first).unwrap();
        packaged(packages.path(), "1.1.0");
        let trial = store.prepare_launch(PROTOCOL_VERSION).unwrap();
        assert!(trial.trial, "the newer package runs as a trial");
        assert_eq!(store.state().previous.as_deref(), Some("1.0.0"));

        let fake = FakePackages::with(&["paneflow-browser-runtime-1.2.0"]);
        fake.installed.lock().unwrap().extend([
            "paneflow-browser-runtime-1.0.0".to_string(),
            "paneflow-browser-runtime-1.1.0".to_string(),
        ]);
        let update = check_package_update(
            &HttpFetch,
            &feed,
            &[public],
            &store,
            connected(fake),
            Manager::Apt,
        );
        let Update::Offered(system) = &update else {
            panic!("a newer packaged version is offered during the trial: {update:?}");
        };
        assert!(
            system.package.unused.is_empty(),
            "neither the trial nor its fallback is removed: {:?}",
            system.package.unused
        );
    }

    #[test]
    fn the_system_location_is_read_only_for_a_system_package_installation() {
        assert_eq!(
            system_runtime_dir_with(Some(Manager::Apt), None, false),
            Some(PathBuf::from(SYSTEM_RUNTIME_DIR))
        );
        assert_eq!(system_runtime_dir_with(None, None, false), None);
        assert_eq!(
            system_runtime_dir_with(None, Some("/tmp/packages".into()), false),
            None,
            "a release build ignores the override"
        );
        assert_eq!(
            system_runtime_dir_with(None, Some("/tmp/packages".into()), true),
            Some(PathBuf::from("/tmp/packages"))
        );
    }
}
