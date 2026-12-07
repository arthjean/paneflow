#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use std::sync::atomic::AtomicBool;

use paneflow_packagekit::{Error, PackageKit, PackageManager, find, install_runtime};

const INSTALL_ENV: &str = "PANEFLOW_PACKAGEKIT_INSTALL";
const KEEP_ENV: &str = "PANEFLOW_PACKAGEKIT_KEEP";
const INSTALLED_ENV: &str = "PANEFLOW_PACKAGEKIT_INSTALLED";
const EXPECT_ENV: &str = "PANEFLOW_PACKAGEKIT_EXPECT";

fn list(name: &str) -> Vec<String> {
    std::env::var(name)
        .unwrap_or_default()
        .split(',')
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn packagekit_installs_the_runtime_package_of_a_version_with_the_callers_authorization() {
    let Ok(version) = std::env::var(INSTALL_ENV) else {
        eprintln!("{INSTALL_ENV} names no runtime version; the system-package probe sets it");
        return;
    };
    let manager = PackageKit::connect().unwrap();
    let offer = find(&manager, &version, &list(INSTALLED_ENV), &list(KEEP_ENV)).unwrap();
    println!(
        "offer: {} ({}), {} bytes, unused: {:?}",
        offer.package.name,
        offer.package.id,
        offer.bytes.unwrap_or_default(),
        offer
            .unused
            .iter()
            .map(|package| &package.name)
            .collect::<Vec<_>>()
    );
    let mut seen = Vec::new();
    let result = install_runtime(&manager, &offer, &AtomicBool::new(false), &mut |percent| {
        seen.push(percent)
    });
    println!("progress: {seen:?}");
    match std::env::var(EXPECT_ENV).as_deref() {
        Ok("refused") => assert_eq!(result, Err(Error::NotAuthorized)),
        _ => {
            result.unwrap();
            let after = manager
                .resolve(std::slice::from_ref(&offer.package.name))
                .unwrap();
            assert!(after.iter().any(|package| package.installed), "{after:?}");
            println!("installed: {}", offer.package.name);
        }
    }
}
