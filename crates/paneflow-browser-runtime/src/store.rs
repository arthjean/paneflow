use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::manifest::{MANIFEST_FILE_NAME, RuntimeManifest, is_valid_version};

pub const STATE_FILE_NAME: &str = "state.json";
pub const SYSTEM_RUNTIME_DIR: &str = "/usr/lib/paneflow/browser-runtime";
pub const VERSIONS_DIR_NAME: &str = "versions";
pub const DOWNLOADS_DIR_NAME: &str = "downloads";
pub const STAGING_DIR_NAME: &str = "staging";
const LOCK_FILE_NAME: &str = "store.lock";

static STAGING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreState {
    pub current: Option<String>,
    pub previous: Option<String>,
    pub staged: Option<String>,
    pub trial: bool,
    pub rejected: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRuntime {
    pub version: String,
    pub dir: PathBuf,
    pub binary: PathBuf,
    pub manifest: RuntimeManifest,
    pub staged: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeStatus {
    Installed(Box<InstalledRuntime>),
    Missing,
    Incompatible {
        version: String,
        protocols: Vec<u32>,
    },
    Broken {
        version: String,
        reason: String,
    },
}

impl RuntimeStatus {
    pub fn installed(&self) -> Option<&InstalledRuntime> {
        match self {
            Self::Installed(runtime) => Some(runtime.as_ref()),
            Self::Missing | Self::Incompatible { .. } | Self::Broken { .. } => None,
        }
    }

    pub fn describe(&self, protocol: u32) -> String {
        match self {
            Self::Installed(runtime) => format!("browser runtime {} is installed", runtime.version),
            Self::Missing => "no browser runtime is installed".to_string(),
            Self::Incompatible { version, protocols } => format!(
                "browser runtime {version} speaks protocol {protocols:?} and this Paneflow needs {protocol}: the browser engine needs an update"
            ),
            Self::Broken { version, reason } => {
                format!("browser runtime {version} cannot be used: {reason}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub binary: PathBuf,
    pub version: String,
    pub trial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Current,
    Staged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeSource {
    Home,
    System,
}

impl RuntimeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    versions: PathBuf,
    source: RuntimeSource,
    host: String,
    host_binary: String,
}

impl Store {
    pub fn for_home(home: &Path, host_binary: &str) -> Self {
        Self::at(paneflow_home::browser_runtime_dir_in(home), host_binary)
    }

    pub fn at(root: PathBuf, host_binary: &str) -> Self {
        Self {
            versions: root.join(VERSIONS_DIR_NAME),
            root,
            source: RuntimeSource::Home,
            host: host_binary.to_string(),
            host_binary: crate::manifest::host_executable_path(host_binary),
        }
    }

    pub fn system(home: &Path, versions: PathBuf, host_binary: &str) -> Self {
        Self {
            versions,
            source: RuntimeSource::System,
            ..Self::for_home(home, host_binary)
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn source(&self) -> RuntimeSource {
        self.source
    }

    pub fn versions_dir(&self) -> &Path {
        &self.versions
    }

    pub fn host_binary_name(&self) -> &str {
        &self.host_binary
    }

    pub fn host_name(&self) -> &str {
        &self.host
    }

    pub fn version_dir(&self, version: &str) -> PathBuf {
        self.versions.join(version)
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join(DOWNLOADS_DIR_NAME)
    }

    pub fn new_staging_dir(&self) -> io::Result<PathBuf> {
        let base = self.root.join(STAGING_DIR_NAME);
        std::fs::create_dir_all(&base)?;
        let sequence = STAGING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("{}-{sequence}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir(&dir)?;
        Ok(dir)
    }

    pub fn state(&self) -> StoreState {
        let path = self.root.join(STATE_FILE_NAME);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                log::warn!(
                    "browser runtime: {} is unreadable ({error}); treating the runtime as missing",
                    path.display()
                );
                StoreState::default()
            }),
            Err(_) => StoreState::default(),
        }
    }

    pub fn installed_versions(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.versions) else {
            return Vec::new();
        };
        let mut versions: Vec<(semver::Version, String)> = entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| is_valid_version(name))
            .filter_map(|name| {
                semver::Version::parse(&name)
                    .ok()
                    .map(|parsed| (parsed, name))
            })
            .collect();
        versions.sort();
        versions.into_iter().map(|(_, name)| name).collect()
    }

    pub fn effective_state(&self, protocol: u32) -> StoreState {
        self.reconcile(self.state(), protocol)
    }

    fn reconcile(&self, mut state: StoreState, protocol: u32) -> StoreState {
        if self.source == RuntimeSource::Home {
            return state;
        }
        let installed = self.installed_versions();
        let present = |version: &Option<String>| {
            version
                .as_ref()
                .is_some_and(|version| installed.contains(version))
        };
        if !present(&state.staged) {
            state.staged = None;
        }
        if !present(&state.previous) {
            state.previous = None;
        }
        if !present(&state.current) {
            state.current = if state.trial {
                state.previous.take()
            } else {
                None
            };
            state.trial = false;
        }
        let candidates: Vec<&String> = installed
            .iter()
            .filter(|version| !state.rejected.contains(version))
            .collect();
        let newest_usable = candidates
            .iter()
            .rev()
            .find(|version| self.inspect(version, protocol).is_ok())
            .map(|version| (*version).clone());
        let current_usable = state
            .current
            .as_deref()
            .is_some_and(|current| self.inspect(current, protocol).is_ok());
        if current_usable {
            if let (Some(current), Some(newest)) = (state.current.as_deref(), newest_usable)
                && newer(&newest, current)
                && state.staged.as_deref() != Some(newest.as_str())
            {
                state.staged = Some(newest);
            }
            return state;
        }
        if let Some(choice) = newest_usable.or_else(|| candidates.last().map(|v| (*v).clone()))
            && state.current.as_deref() != Some(choice.as_str())
        {
            state.current = Some(choice);
            state.previous = None;
            state.staged = None;
            state.trial = false;
        }
        state
    }

    pub fn status(&self, protocol: u32) -> RuntimeStatus {
        let state = self.effective_state(protocol);
        let Some(current) = state.current.clone() else {
            return RuntimeStatus::Missing;
        };
        match self.inspect(&current, protocol) {
            Ok(mut runtime) => {
                runtime.staged = state.staged;
                RuntimeStatus::Installed(Box::new(runtime))
            }
            Err(status) => status,
        }
    }

    pub fn inspect(&self, version: &str, protocol: u32) -> Result<InstalledRuntime, RuntimeStatus> {
        let broken = |reason: String| RuntimeStatus::Broken {
            version: version.to_string(),
            reason,
        };
        if !is_valid_version(version) {
            return Err(broken("its name is not a runtime version".to_string()));
        }
        let dir = self.version_dir(version);
        let manifest = read_manifest(&dir).map_err(broken)?;
        if manifest.runtime_version != version {
            return Err(broken(format!(
                "its manifest names version {}",
                manifest.runtime_version
            )));
        }
        if !manifest.speaks(protocol) {
            return Err(RuntimeStatus::Incompatible {
                version: version.to_string(),
                protocols: manifest.protocol_versions,
            });
        }
        let binary = dir.join(crate::manifest::host_executable_path_for(
            &self.host,
            &manifest.target,
        ));
        if !binary.is_file() {
            return Err(broken(format!("{} is missing", binary.display())));
        }
        Ok(InstalledRuntime {
            version: version.to_string(),
            dir,
            binary,
            manifest,
            staged: None,
        })
    }

    pub fn prepare_launch(&self, protocol: u32) -> Result<Launch, RuntimeStatus> {
        let _lock = self.lock();
        let recorded = self.state();
        let mut state = self.reconcile(recorded.clone(), protocol);
        if state.staged.is_none()
            && state != recorded
            && let Err(error) = self.write_state(&state)
        {
            log::warn!("browser runtime: cannot record the installed runtime versions: {error}");
        }
        if let Some(staged) = state.staged.take() {
            let mut discarded = None;
            match self.inspect(&staged, protocol) {
                Ok(_) if Some(&staged) != state.current.as_ref() => {
                    if state.trial {
                        discarded = state.current.take();
                    } else {
                        state.previous = state.current.take();
                    }
                    state.current = Some(staged);
                    state.trial = true;
                }
                Ok(_) => {}
                Err(status) => {
                    log::warn!(
                        "browser runtime: dropping the staged runtime: {}",
                        status.describe(protocol)
                    );
                    discarded = Some(staged);
                }
            }
            match self.write_state(&state) {
                Ok(()) => {
                    if let Some(discarded) = discarded {
                        self.remove_version(&discarded);
                    }
                }
                Err(error) => {
                    log::warn!(
                        "browser runtime: cannot record the staged runtime, so the current one starts unchanged: {error}"
                    );
                    state = recorded;
                }
            }
        }
        let current = state.current.clone().ok_or(RuntimeStatus::Missing)?;
        let runtime = self.inspect(&current, protocol)?;
        Ok(Launch {
            binary: runtime.binary,
            version: current,
            trial: state.trial,
        })
    }

    pub fn confirm(&self, launch: &Launch) -> io::Result<()> {
        if !launch.trial {
            return Ok(());
        }
        let _lock = self.lock();
        let mut state = self.state();
        if !state.trial || state.current.as_deref() != Some(launch.version.as_str()) {
            return Ok(());
        }
        state.trial = false;
        let replaced = state.previous.take();
        self.write_state(&state)?;
        if let Some(replaced) = replaced {
            self.remove_version(&replaced);
        }
        Ok(())
    }

    pub fn roll_back(&self, launch: &Launch, protocol: u32) -> io::Result<Option<Launch>> {
        if !launch.trial {
            return Ok(None);
        }
        let _lock = self.lock();
        let mut state = self.state();
        if !state.trial || state.current.as_deref() != Some(launch.version.as_str()) {
            return Ok(None);
        }
        state.trial = false;
        state.current = state.previous.take();
        if !state.rejected.contains(&launch.version) {
            state.rejected.push(launch.version.clone());
        }
        self.write_state(&state)?;
        self.remove_version(&launch.version);
        Ok(state
            .current
            .as_deref()
            .and_then(|version| self.inspect(version, protocol).ok())
            .map(|runtime| Launch {
                binary: runtime.binary,
                version: runtime.version,
                trial: false,
            }))
    }

    pub fn add_version(&self, unpacked: &Path, protocol: u32) -> io::Result<Placement> {
        if self.source == RuntimeSource::System {
            return Err(io::Error::other(format!(
                "the browser runtime under {} is installed by the system's package manager",
                self.versions.display()
            )));
        }
        let manifest = read_manifest(unpacked).map_err(io::Error::other)?;
        let version = manifest.runtime_version.clone();
        if !is_valid_version(&version) {
            return Err(io::Error::other(format!(
                "{version} is not a runtime version"
            )));
        }
        let _lock = self.lock();
        let mut state = self.state();
        let current_usable = state
            .current
            .as_deref()
            .is_some_and(|current| self.inspect(current, protocol).is_ok());
        if current_usable && state.current.as_deref() == Some(version.as_str()) {
            std::fs::remove_dir_all(unpacked)?;
            return Ok(Placement::Current);
        }
        let destination = self.version_dir(&version);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if destination.exists() {
            let displaced = self.new_staging_dir()?.join("displaced");
            std::fs::rename(&destination, &displaced)?;
            let _ = std::fs::remove_dir_all(displaced.parent().unwrap_or(&displaced));
        }
        std::fs::rename(unpacked, &destination)?;
        state.rejected.retain(|rejected| rejected != &version);
        let placement = if current_usable {
            if let Some(replaced) = state.staged.replace(version.clone())
                && replaced != version
            {
                self.remove_version(&replaced);
            }
            Placement::Staged
        } else {
            let replaced = [
                state.current.replace(version.clone()),
                state.previous.take(),
                state.staged.take(),
            ];
            state.trial = false;
            self.write_state(&state)?;
            for replaced in replaced.into_iter().flatten() {
                if replaced != version {
                    self.remove_version(&replaced);
                }
            }
            return Ok(Placement::Current);
        };
        self.write_state(&state)?;
        Ok(placement)
    }

    pub fn clear_scratch(&self) {
        for name in [STAGING_DIR_NAME, DOWNLOADS_DIR_NAME] {
            let dir = self.root.join(name);
            if dir.exists()
                && let Err(error) = std::fs::remove_dir_all(&dir)
            {
                log::debug!("browser runtime: cannot clear {}: {error}", dir.display());
            }
        }
    }

    fn remove_version(&self, version: &str) {
        if self.source == RuntimeSource::System || !is_valid_version(version) {
            return;
        }
        let dir = self.version_dir(version);
        if dir.exists()
            && let Err(error) = std::fs::remove_dir_all(&dir)
        {
            log::warn!("browser runtime: cannot remove {}: {error}", dir.display());
        }
    }

    fn write_state(&self, state: &StoreState) -> io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        let path = self.root.join(STATE_FILE_NAME);
        let temporary = self
            .root
            .join(format!("{STATE_FILE_NAME}.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
        {
            let mut file = File::create(&temporary)?;
            io::Write::write_all(&mut file, &bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&temporary, &path)?;
        sync_dir(&self.root);
        Ok(())
    }

    fn lock(&self) -> Option<File> {
        if let Err(error) = std::fs::create_dir_all(&self.root) {
            log::warn!(
                "browser runtime: cannot create {}: {error}",
                self.root.display()
            );
            return None;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(LOCK_FILE_NAME))
            .ok()?;
        match file.lock() {
            Ok(()) => Some(file),
            Err(error) => {
                log::warn!("browser runtime: cannot lock the runtime store: {error}");
                None
            }
        }
    }
}

fn newer(candidate: &str, than: &str) -> bool {
    match (
        semver::Version::parse(candidate),
        semver::Version::parse(than),
    ) {
        (Ok(candidate), Ok(than)) => candidate > than,
        _ => false,
    }
}

pub fn read_manifest(dir: &Path) -> Result<RuntimeManifest, String> {
    let path = dir.join(MANIFEST_FILE_NAME);
    let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}
