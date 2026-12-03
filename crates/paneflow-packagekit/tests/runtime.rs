#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use paneflow_packagekit::{
    Error, Manager, Package, PackageManager, find, install_runtime, runtime_package_name,
};

#[derive(Default)]
struct Fake {
    available: Vec<Package>,
    installed: Mutex<Vec<Package>>,
    refuse: Option<Error>,
    calls: Mutex<Vec<String>>,
}

fn package(name: &str, version: &str, installed: bool) -> Package {
    let data = if installed { "installed" } else { "paneflow" };
    Package::from_id(&format!("{name};{version};amd64;{data}"), installed).unwrap()
}

impl PackageManager for Fake {
    fn refresh(&self) -> Result<(), Error> {
        self.calls.lock().unwrap().push("refresh".into());
        Ok(())
    }

    fn resolve(&self, names: &[String]) -> Result<Vec<Package>, Error> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("resolve {}", names.join(" ")));
        let installed = self.installed.lock().unwrap().clone();
        Ok(installed
            .into_iter()
            .chain(self.available.iter().cloned())
            .filter(|package| names.contains(&package.name))
            .collect())
    }

    fn download_size(&self, _package: &Package) -> Result<Option<u64>, Error> {
        Ok(Some(137_117_148))
    }

    fn install(
        &self,
        packages: &[Package],
        _cancel: &AtomicBool,
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), Error> {
        self.calls.lock().unwrap().push(format!(
            "install {}",
            packages
                .iter()
                .map(|package| package.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        ));
        if let Some(error) = &self.refuse {
            return Err(error.clone());
        }
        progress(50);
        progress(100);
        let mut installed = self.installed.lock().unwrap();
        for package in packages {
            installed.push(Package {
                installed: true,
                ..package.clone()
            });
        }
        Ok(())
    }

    fn remove(&self, packages: &[Package]) -> Result<(), Error> {
        self.calls.lock().unwrap().push(format!(
            "remove {}",
            packages
                .iter()
                .map(|package| package.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        ));
        self.installed
            .lock()
            .unwrap()
            .retain(|installed| !packages.iter().any(|gone| gone.name == installed.name));
        Ok(())
    }
}

#[test]
fn the_runtime_package_is_found_by_version_with_its_size() {
    let fake = Fake {
        available: vec![package(&runtime_package_name("0.2.0"), "0.2.0", false)],
        ..Fake::default()
    };
    let offer = find(&fake, "0.2.0", &[], &[]).unwrap();
    assert_eq!(offer.package.name, "paneflow-browser-runtime-0.2.0");
    assert_eq!(offer.bytes, Some(137_117_148));
    assert!(offer.unused.is_empty());
    assert_eq!(
        fake.calls.lock().unwrap()[..2],
        [
            "refresh".to_string(),
            "resolve paneflow-browser-runtime-0.2.0".to_string()
        ]
    );
}

#[test]
fn a_version_missing_from_the_repository_is_named() {
    let fake = Fake::default();
    assert_eq!(
        find(&fake, "0.9.0", &[], &[]),
        Err(Error::NotFound("paneflow-browser-runtime-0.9.0".into()))
    );
}

#[test]
fn an_update_keeps_the_version_in_use_and_removes_only_the_unused_ones() {
    let fake = Fake {
        available: vec![package(&runtime_package_name("0.3.0"), "0.3.0", false)],
        installed: Mutex::new(vec![
            package(&runtime_package_name("0.1.0"), "0.1.0", true),
            package(&runtime_package_name("0.2.0"), "0.2.0", true),
        ]),
        ..Fake::default()
    };
    let installed = ["0.1.0".to_string(), "0.2.0".to_string()];
    let offer = find(&fake, "0.3.0", &installed, &["0.2.0".to_string()]).unwrap();
    assert_eq!(
        offer
            .unused
            .iter()
            .map(|package| package.name.as_str())
            .collect::<Vec<_>>(),
        ["paneflow-browser-runtime-0.1.0"]
    );
    let mut seen = Vec::new();
    install_runtime(&fake, &offer, &AtomicBool::new(false), &mut |percent| {
        seen.push(percent)
    })
    .unwrap();
    assert_eq!(seen, [50, 100]);
    let names: Vec<String> = fake
        .installed
        .lock()
        .unwrap()
        .iter()
        .map(|package| package.name.clone())
        .collect();
    assert_eq!(
        names,
        [
            "paneflow-browser-runtime-0.2.0",
            "paneflow-browser-runtime-0.3.0"
        ]
    );
}

#[test]
fn a_refused_authentication_installs_and_removes_nothing() {
    let fake = Fake {
        available: vec![package(&runtime_package_name("0.3.0"), "0.3.0", false)],
        installed: Mutex::new(vec![package(&runtime_package_name("0.1.0"), "0.1.0", true)]),
        refuse: Some(Error::NotAuthorized),
        ..Fake::default()
    };
    let offer = find(&fake, "0.3.0", &["0.1.0".to_string()], &[]).unwrap();
    assert_eq!(offer.unused.len(), 1);
    assert_eq!(
        install_runtime(&fake, &offer, &AtomicBool::new(false), &mut |_| {}),
        Err(Error::NotAuthorized)
    );
    assert!(
        !fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call.starts_with("remove"))
    );
    assert_eq!(fake.installed.lock().unwrap().len(), 1);
}

#[test]
fn the_command_without_packagekit_names_the_exact_package() {
    assert_eq!(
        Manager::Apt.install_command("0.2.0"),
        "sudo apt install paneflow-browser-runtime-0.2.0"
    );
    assert_eq!(
        Manager::Dnf.install_command("0.2.0"),
        "sudo dnf install paneflow-browser-runtime-0.2.0"
    );
    assert_eq!(
        Manager::Zypper.install_command("1.0.0-rc.1"),
        "sudo zypper install paneflow-browser-runtime-1.0.0-rc.1"
    );
}
