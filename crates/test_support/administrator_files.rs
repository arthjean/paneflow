#![allow(dead_code, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

const ADMINISTRATORS: &str = "*S-1-5-32-544";
const SYSTEM: &str = "*S-1-5-18";
const CREATOR: &str = "*S-1-3-0";
const USERS: &str = "*S-1-5-32-545";

fn icacls(path: &Path, changes: &[String]) {
    let changed = Command::new("icacls.exe")
        .arg(path)
        .args(changes)
        .output()
        .unwrap();
    assert!(changed.status.success(), "{changed:?}");
}

fn only(path: &Path, granted: &[String]) {
    icacls(
        path,
        &[&["/inheritance:r".into(), "/grant".into()], granted].concat(),
    );
}

pub struct Restored(PathBuf);

impl Restored {
    pub fn kept(self) {
        std::mem::forget(self);
    }
}

impl Drop for Restored {
    fn drop(&mut self) {
        let _ = Command::new("icacls.exe")
            .arg(&self.0)
            .args(["/reset", "/T", "/C", "/Q"])
            .output();
    }
}

fn close_folder(folder: &Path, owners: &[&str]) -> Restored {
    let mut granted: Vec<String> = owners
        .iter()
        .map(|owner| format!("{owner}:(OI)(CI)F"))
        .collect();
    granted.push(format!("{CREATOR}:(OI)(CI)(IO)F"));
    granted.push(format!("{USERS}:(OI)(CI)RX"));
    granted.push(format!("{USERS}:(CI)(AD,WD)"));
    only(folder, &granted);
    Restored(folder.to_path_buf())
}

pub fn folder_on_a_server_drive(folder: &Path) -> Restored {
    std::fs::create_dir(folder).unwrap();
    close_folder(folder, &[ADMINISTRATORS, SYSTEM])
}

pub fn folder_changed_only_by_the_system(folder: &Path) -> Restored {
    close_folder(folder, &[SYSTEM])
}

pub fn made_by_an_administrator(file: &Path) -> Restored {
    only(
        file,
        &[
            format!("{ADMINISTRATORS}:F"),
            format!("{SYSTEM}:F"),
            format!("{USERS}:RX"),
        ],
    );
    Restored(file.to_path_buf())
}

pub fn inherited_from_an_administrators_folder(folder: &Path, file: &Path) -> Restored {
    icacls(folder, &["/remove:g".into(), CREATOR.into()]);
    icacls(file, &["/reset".into()]);
    Restored(file.to_path_buf())
}

pub fn open_only_to_the_system(file: &Path) -> Restored {
    only(file, &[format!("{SYSTEM}:F")]);
    Restored(file.to_path_buf())
}

pub fn changed_only_by_the_system(file: &Path) -> Restored {
    only(file, &[format!("{SYSTEM}:F"), format!("{USERS}:RX")]);
    Restored(file.to_path_buf())
}
