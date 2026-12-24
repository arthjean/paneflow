use super::*;
use crate::{SessionHost, server::RemoteAccess};
use paneflow_api::methods::host::PairedDevice;
use paneflow_relay_protocol::Identity as Key;
use paneflow_wire::http::{refused_by_listener, refused_unpaired_device};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Weak, atomic::AtomicBool};

pub(crate) type Target = (Weak<SessionHost>, Arc<AtomicBool>);

fn path(home: &Path, name: &str) -> io::Result<PathBuf> {
    let dir = paneflow_home::pairing_dir_in(home);
    paneflow_home::create_private_dir_all(&dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    paneflow_home::secure_home_dir(&dir, true)?;
    #[cfg(windows)]
    protect(&dir)?;
    let path = dir.join(name);
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}

#[cfg(windows)]
fn protect(dir: &Path) -> io::Result<()> {
    use interprocess::os::windows::security_descriptor::{
        AsSecurityDescriptorMut, SecurityDescriptor,
    };
    use widestring::U16CString;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SetFileSecurityW,
    };
    let user = crate::sandbox::current_user_sid().map_err(io::Error::other)?;
    let sddl =
        U16CString::from_str(format!("D:P(A;OICI;FA;;;{user})")).map_err(io::Error::other)?;
    let mut descriptor = SecurityDescriptor::deserialize(sddl.as_ucstr())?;
    let path = U16CString::from_os_str(dir).map_err(io::Error::other)?;
    if unsafe {
        SetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.as_sd_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn save(home: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    paneflow_home::write_atomically(&path(home, name)?, &serde_json::to_vec(value)?)
}

pub(super) fn load<T: serde::de::DeserializeOwned>(home: &Path, name: &str) -> io::Result<T> {
    let (file, _) = paneflow_home::open_regular_for_reading(&path(home, name)?)?;
    Ok(serde_json::from_reader(file)?)
}

fn unreadable() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "Could not read paired devices.")
}

#[derive(Serialize, Deserialize)]
struct Identity {
    key: Vec<u8>,
    devices: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    paired_at: BTreeMap<String, String>,
}

pub(super) struct KnownDevice {
    pub(super) id: String,
    pub(super) name: String,
}

pub(super) struct Registry {
    home: PathBuf,
    identity: Identity,
    target: Option<Target>,
    grants: BTreeMap<String, RemoteAccess>,
}

impl Registry {
    pub(super) fn open(home: &Path, target: Option<Target>) -> io::Result<(Self, rcgen::KeyPair)> {
        let identity: Identity = match load(home, "server") {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let identity = Identity {
                    key: Device::generate()?.0.serialize_der(),
                    devices: BTreeMap::new(),
                    paired_at: BTreeMap::new(),
                };
                save(home, "server", &identity)?;
                identity
            }
            Err(e) => return Err(e),
        };
        let key = rcgen::KeyPair::try_from(identity.key.as_slice()).map_err(io::Error::other)?;
        Ok((Self::new(home, identity, target), key))
    }

    fn new(home: &Path, identity: Identity, target: Option<Target>) -> Self {
        Self {
            home: home.into(),
            identity,
            target,
            grants: BTreeMap::new(),
        }
    }

    pub(super) fn devices(home: &Path) -> Result<BTreeMap<String, String>, ApiError> {
        match load::<Identity>(home, "server") {
            Ok(identity) => Ok(identity.devices),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(unreadable()),
        }
    }

    pub(super) fn remove_offline(home: &Path, id: &str) -> Result<(), ApiError> {
        let identity = load(home, "server").map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => missing(),
            _ => unreadable(),
        })?;
        Self::new(home, identity, None).remove(id)
    }

    pub(super) fn offline(home: &Path) -> Result<Vec<PairedDevice>, ApiError> {
        match load(home, "server") {
            Ok(identity) => Ok(Self::new(home, identity, None).paired()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(unreadable()),
        }
    }

    pub(super) fn paired(&self) -> Vec<PairedDevice> {
        let mut devices: Vec<_> = self
            .identity
            .devices
            .iter()
            .map(|(id, name)| PairedDevice {
                id: id.clone(),
                name: name.clone(),
                paired_at: self.identity.paired_at.get(id).cloned(),
                connected: self.grants.get(id).is_some_and(RemoteAccess::is_connected),
            })
            .collect();
        devices.sort_by(|a, b| a.paired_at.cmp(&b.paired_at));
        devices
    }

    pub(super) fn identities(&self) -> BTreeSet<Key> {
        self.identity
            .devices
            .keys()
            .filter_map(|id| id.parse().ok())
            .collect()
    }

    pub(super) fn is_paired(&self, key: Hash) -> bool {
        self.identity.devices.contains_key(&device_id(key))
    }

    fn update(&mut self, change: impl FnOnce(&mut Identity)) -> Result<(), ApiError> {
        let old = (
            self.identity.devices.clone(),
            self.identity.paired_at.clone(),
        );
        change(&mut self.identity);
        if save(&self.home, "server", &self.identity).is_err() {
            (self.identity.devices, self.identity.paired_at) = old;
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Could not save paired devices.",
            ));
        }
        Ok(())
    }

    pub(super) fn add(&mut self, request: &PairingRequest) -> Result<(), ApiError> {
        let id = request.device_id.clone();
        self.update(|identity| {
            identity.devices.insert(id.clone(), request.name.clone());
            identity.paired_at.insert(id, paneflow_api::time::now());
        })
    }

    pub(super) fn remove(&mut self, id: &str) -> Result<(), ApiError> {
        if !self.identity.devices.contains_key(id) {
            return Err(missing());
        }
        self.update(|identity| {
            identity.devices.remove(id);
            identity.paired_at.remove(id);
        })?;
        if let Some(grant) = self.grants.remove(id) {
            grant.revoke();
        }
        Ok(())
    }

    pub(super) fn revoke_all(&mut self) {
        self.target = None;
        for grant in self.grants.values() {
            grant.revoke();
        }
    }

    pub(super) fn door(
        &mut self,
        key: Hash,
    ) -> Result<(paneflow_wire::FrontDoor, RemoteAccess, KnownDevice), ApiError> {
        let id = device_id(key);
        let Some(name) = self.identity.devices.get(&id).cloned() else {
            return Err(refused_unpaired_device());
        };
        let device = KnownDevice {
            id: id.clone(),
            name,
        };
        let Some((host, shutdown)) = self
            .target
            .as_ref()
            .and_then(|(host, shutdown)| Some((host.upgrade()?, shutdown)))
        else {
            return Err(refused_by_listener());
        };
        let grant = self
            .grants
            .entry(id.clone())
            .or_insert_with(|| RemoteAccess::paired(id));
        Ok((
            crate::server::remote_front_door(host, shutdown.clone(), grant.clone()),
            grant.clone(),
            device,
        ))
    }
}
