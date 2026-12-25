use std::fs;
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Component, Path};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
};
use windows::Win32::UI::Shell::{
    BHID_Transfer, COPYENGINE_E_RECYCLE_BIN_NOT_FOUND, COPYENGINE_E_RECYCLE_FORCE_NUKE,
    COPYENGINE_E_RECYCLE_PATH_TOO_LONG, COPYENGINE_E_RECYCLE_SIZE_TOO_BIG,
    FOLDERID_RecycleBinFolder, IShellItem, ITransferSource, KF_FLAG_DEFAULT,
    SHCreateItemFromParsingName, SHGetKnownFolderItem, TSF_NORMAL,
};
use windows::core::{Error, HSTRING, PCWSTR, Result};

use super::refused;
use crate::local::shown;
use crate::names::windows_refuses;
use crate::problem::Problem;

const LONGEST_PATH: usize = 259;
const CLUSTER: u64 = 4096;
const MIB: u64 = 1024 * 1024;
const SHARE_OF_A_DISK: u64 = 20;
const BINS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket";
const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const IS_OFF: &str = "the Recycle Bin is turned off for this disk";
const HAS_NONE: &str = "this disk has no Recycle Bin for it";
const TOO_LARGE: &str = "it is larger than the Recycle Bin of this disk may hold";
const TOO_LONG: &str = "it is, or holds, a path too long for the Recycle Bin";

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok()?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn recycle(path: &str) -> Result<()> {
    let _apartment = Apartment::enter()?;
    unsafe {
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let source: ITransferSource = item.GetParent()?.BindToHandler(None, &BHID_Transfer)?;
        source
            .RecycleItem(&item, &bin, TSF_NORMAL.0.cast_unsigned())
            .map(drop)
    }
}

fn why_not_all_of(path: &Path, room: u64) -> std::io::Result<Option<&'static str>> {
    let mut size = 0_u64;
    let mut open = Vec::new();
    let mut path = path.to_path_buf();
    loop {
        if shown(&path).encode_utf16().count() > LONGEST_PATH {
            return Ok(Some(TOO_LONG));
        }
        let told = fs::symlink_metadata(&path)?;
        size = size.saturating_add(told.len().div_ceil(CLUSTER).saturating_mul(CLUSTER));
        if size > room {
            return Ok(Some(TOO_LARGE));
        }
        if told.is_dir() {
            open.push(fs::read_dir(&path)?);
        }
        path = loop {
            let Some(folder) = open.last_mut() else {
                return Ok(None);
            };
            match folder.next() {
                Some(entry) => break entry?.path(),
                None => drop(open.pop()),
            }
        };
    }
}

struct Settings {
    user: HKEY,
    machine: HKEY,
}

impl Settings {
    const REAL: Self = Self {
        user: HKEY_CURRENT_USER,
        machine: HKEY_LOCAL_MACHINE,
    };

    fn number(root: HKEY, key: &str, name: &str) -> Result<Option<u32>> {
        let mut value = 0_u32;
        let mut size = 4_u32;
        let read = unsafe {
            RegGetValueW(
                root,
                &HSTRING::from(key),
                &HSTRING::from(name),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&raw mut size),
            )
        };
        if read == ERROR_FILE_NOT_FOUND || read == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        read.ok().map(|()| Some(value))
    }

    fn room_for(&self, volume: &str, disk: u64) -> Result<Option<u64>> {
        let own = format!(r"{BINS}\Volume\{volume}");
        for (root, key, name) in [
            (self.user, POLICIES, "NoRecycleFiles"),
            (self.machine, POLICIES, "NoRecycleFiles"),
            (self.user, BINS, "NukeOnDelete"),
            (self.machine, BINS, "NukeOnDelete"),
            (self.user, &own, "NukeOnDelete"),
        ] {
            if Self::number(root, key, name)?.is_some_and(|value| value != 0) {
                return Ok(None);
            }
        }
        let mut room = Self::number(self.user, &own, "MaxCapacity")?
            .map_or(disk / SHARE_OF_A_DISK, |most| u64::from(most) * MIB);
        for root in [self.user, self.machine] {
            if let Some(percent) = Self::number(root, POLICIES, "RecycleBinSize")? {
                room = room.min(disk / 100 * u64::from(percent));
            }
        }
        Ok(Some(room))
    }
}

fn text(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn volume_of(path: &Path) -> Result<(String, u64)> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = vec![0_u16; path.len() + 2];
    let mut name = [0_u16; 64];
    let mut disk = 0;
    unsafe {
        GetVolumePathNameW(PCWSTR(path.as_ptr()), &mut root)?;
        GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut name)?;
        GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&raw mut disk), None)?;
    }
    let name = text(&name);
    let id = name
        .find('{')
        .and_then(|start| name.get(start..start + 38))
        .ok_or_else(|| Error::from(ERROR_PATH_NOT_FOUND))?;
    Ok((id.to_string(), disk))
}

fn why(error: &Error) -> String {
    match error.code() {
        COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => HAS_NONE.into(),
        COPYENGINE_E_RECYCLE_FORCE_NUKE => IS_OFF.into(),
        COPYENGINE_E_RECYCLE_SIZE_TOO_BIG => TOO_LARGE.into(),
        COPYENGINE_E_RECYCLE_PATH_TOO_LONG => TOO_LONG.into(),
        code => format!("{} ({:#010x})", error.message(), code.0),
    }
}

fn check(path: &Path, settings: &Settings) -> std::result::Result<(), Problem> {
    for component in path.components() {
        if let Component::Normal(name) = component {
            let name = name
                .to_str()
                .ok_or_else(|| refused(path, "its name is not valid Unicode"))?;
            if let Some(why) = windows_refuses(name) {
                return Err(refused(path, &format!("{name:?} {why}")));
            }
        }
    }
    let (volume, disk) = volume_of(path).map_err(|_| refused(path, HAS_NONE))?;
    let room = settings
        .room_for(&volume, disk)
        .map_err(|error| refused(path, &error.message()))?
        .ok_or_else(|| refused(path, IS_OFF))?;
    match why_not_all_of(path, room) {
        Ok(None) => Ok(()),
        Ok(Some(why)) => Err(refused(path, why)),
        Err(error) => Err(refused(path, &error.to_string())),
    }
}

pub(super) fn take(path: &Path) -> std::result::Result<(), Problem> {
    check(path, &Settings::REAL)?;
    let plain = shown(path);
    let recycled = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("paneflow-files-trash".into())
            .spawn_scoped(scope, || recycle(&plain))
            .map(std::thread::ScopedJoinHandle::join)
    });
    match recycled {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(error))) => Err(refused(path, &why(&error))),
        Ok(Err(_)) => Err(refused(path, "the Recycle Bin failed")),
        Err(error) => Err(refused(path, &error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Registry::{
        KEY_ALL_ACCESS, REG_DWORD, RegCloseKey, RegLoadAppKeyW, RegSetKeyValueW,
    };

    use super::*;
    use crate::Reason;
    use crate::local::exact;

    struct Hive {
        root: HKEY,
        _folder: tempfile::TempDir,
    }

    impl Hive {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let file = HSTRING::from(folder.path().join("hive").as_path());
            let mut root = HKEY::default();
            unsafe { RegLoadAppKeyW(&file, &raw mut root, KEY_ALL_ACCESS.0, 0, None) }
                .ok()
                .unwrap();
            Self {
                root,
                _folder: folder,
            }
        }

        fn set(&self, key: &str, name: &str, value: u32) {
            let value = value.to_le_bytes();
            unsafe {
                RegSetKeyValueW(
                    self.root,
                    &HSTRING::from(key),
                    &HSTRING::from(name),
                    REG_DWORD.0,
                    Some(value.as_ptr().cast()),
                    4,
                )
            }
            .ok()
            .unwrap();
        }
    }

    impl Drop for Hive {
        fn drop(&mut self) {
            let _ = unsafe { RegCloseKey(self.root) };
        }
    }

    fn refusal(path: &Path, hive: &Hive) -> Option<String> {
        let settings = Settings {
            user: hive.root,
            machine: hive.root,
        };
        let refused = check(path, &settings).err()?;
        assert_eq!(refused.reason, Reason::Unsupported);
        Some(refused.message)
    }

    #[test]
    fn what_the_recycle_bin_could_lose_is_refused_and_stays() {
        let folder = tempfile::tempdir().unwrap();
        let root = exact(folder.path()).unwrap();
        let deep = root
            .join("tree")
            .join("d".repeat(150))
            .join("e".repeat(150));
        fs::create_dir_all(&deep).unwrap();
        let odd = root.join("odd.");
        for path in [deep.join("file"), odd.clone()] {
            fs::write(path, "x").unwrap();
        }
        for path in [&root.join("tree"), &deep.join("file"), &odd] {
            assert_eq!(take(path).unwrap_err().reason, Reason::Unsupported);
        }
        assert!(deep.join("file").exists() && odd.exists());
    }

    #[test]
    fn what_does_not_fit_in_the_bin_of_its_disk_is_refused_before_the_delete() {
        let folder = tempfile::tempdir().unwrap();
        let root = exact(folder.path()).unwrap();
        fs::create_dir(root.join("tree")).unwrap();
        for name in ["tree/a", "tree/b", "small"] {
            fs::write(root.join(name), vec![0; 1_000_000]).unwrap();
        }
        let (volume, disk) = volume_of(&root).unwrap();
        let bin = format!(r"{BINS}\Volume\{volume}");
        let (tree, small) = (root.join("tree"), root.join("small"));

        let hive = Hive::new();
        assert_eq!(refusal(&tree, &hive), None);
        hive.set(&bin, "MaxCapacity", 1);
        assert_eq!(refusal(&small, &hive), None);
        assert!(refusal(&tree, &hive).unwrap().contains(TOO_LARGE));
        hive.set(&bin, "MaxCapacity", 100);
        assert_eq!(refusal(&tree, &hive), None);
        hive.set(POLICIES, "RecycleBinSize", 0);
        assert!(refusal(&small, &hive).unwrap().contains(TOO_LARGE));

        let hive = Hive::new();
        let settings = Settings {
            user: hive.root,
            machine: hive.root,
        };
        assert_eq!(settings.room_for(&volume, disk).unwrap(), Some(disk / 20));
    }

    #[test]
    fn a_bin_that_is_turned_off_refuses_everything() {
        let folder = tempfile::tempdir().unwrap();
        let file = exact(folder.path()).unwrap().join("small");
        fs::write(&file, "x").unwrap();
        let (volume, _) = volume_of(&file).unwrap();
        let bin = format!(r"{BINS}\Volume\{volume}");
        for (key, name) in [
            (bin.as_str(), "NukeOnDelete"),
            (BINS, "NukeOnDelete"),
            (POLICIES, "NoRecycleFiles"),
        ] {
            let hive = Hive::new();
            hive.set(key, name, 0);
            assert_eq!(refusal(&file, &hive), None, "{key} {name}");
            hive.set(key, name, 1);
            assert!(refusal(&file, &hive).unwrap().contains(IS_OFF));
        }
    }
}
