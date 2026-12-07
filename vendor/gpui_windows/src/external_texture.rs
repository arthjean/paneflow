use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::{Arc, OnceLock};

use gpui::ImageId;
use parking_lot::Mutex;
use windows::Win32::Foundation::HANDLE;

pub type Release = Box<dyn FnOnce() + Send>;

pub struct SharedTexture {
    handle: OwnedHandle,
}

impl SharedTexture {
    pub fn new(handle: OwnedHandle) -> Self {
        Self { handle }
    }

    pub(crate) fn raw(&self) -> HANDLE {
        HANDLE(self.handle.as_raw_handle())
    }
}

#[derive(Default)]
pub(crate) struct Entry {
    pub(crate) textures: HashMap<u64, Arc<SharedTexture>>,
    pub(crate) current: Option<u64>,
    current_release: Option<Release>,
    pub(crate) failure: Option<String>,
}

pub(crate) fn registry() -> &'static Mutex<HashMap<ImageId, Entry>> {
    static REGISTRY: OnceLock<Mutex<HashMap<ImageId, Entry>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn record_failure(id: ImageId, reason: String) {
    if let Some(entry) = registry().lock().get_mut(&id) {
        entry.failure = Some(reason);
    }
}

fn device_slot() -> &'static Mutex<Option<[u8; 8]>> {
    static DEVICE: OnceLock<Mutex<Option<[u8; 8]>>> = OnceLock::new();
    DEVICE.get_or_init(|| Mutex::new(None))
}

pub fn device_luid() -> Option<[u8; 8]> {
    *device_slot().lock()
}

pub(crate) fn record_device_luid(luid: [u8; 8]) {
    *device_slot().lock() = Some(luid);
}

pub struct ExternalImage {
    id: ImageId,
}

impl ExternalImage {
    pub fn register(id: ImageId) -> Self {
        registry().lock().entry(id).or_default();
        Self { id }
    }

    pub fn id(&self) -> ImageId {
        self.id
    }

    pub fn insert(&self, key: u64, texture: SharedTexture) {
        if let Some(entry) = registry().lock().get_mut(&self.id) {
            entry.textures.insert(key, Arc::new(texture));
        }
    }

    pub fn remove(&self, key: u64) {
        let now = {
            let mut registry = registry().lock();
            let Some(entry) = registry.get_mut(&self.id) else {
                return;
            };
            entry.textures.remove(&key);
            if entry.current == Some(key) {
                entry.current = None;
                entry.current_release.take()
            } else {
                None
            }
        };
        if let Some(release) = now {
            release();
        }
    }

    pub fn keys(&self) -> Vec<u64> {
        registry()
            .lock()
            .get(&self.id)
            .map(|entry| entry.textures.keys().copied().collect())
            .unwrap_or_default()
    }

    pub fn show(&self, key: u64, release: Release) -> Result<(), Release> {
        let previous = {
            let mut registry = registry().lock();
            let Some(entry) = registry
                .get_mut(&self.id)
                .filter(|entry| entry.textures.contains_key(&key))
            else {
                return Err(release);
            };
            entry.current = Some(key);
            entry.current_release.replace(release)
        };
        if let Some(release) = previous {
            release();
        }
        Ok(())
    }

    pub fn hide(&self) {
        let previous = {
            let mut registry = registry().lock();
            let Some(entry) = registry.get_mut(&self.id) else {
                return;
            };
            entry.current = None;
            entry.current_release.take()
        };
        if let Some(release) = previous {
            release();
        }
    }

    pub fn failure(&self) -> Option<String> {
        registry()
            .lock()
            .get(&self.id)
            .and_then(|entry| entry.failure.clone())
    }
}

impl Drop for ExternalImage {
    fn drop(&mut self) {
        let removed = registry().lock().remove(&self.id);
        if let Some(release) = removed.and_then(|mut entry| entry.current_release.take()) {
            release();
        }
    }
}
