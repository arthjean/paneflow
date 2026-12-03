use std::sync::atomic::AtomicBool;

use crate::{Error, Package, PackageManager};

pub const RUNTIME_PACKAGE: &str = "paneflow-browser-runtime";

pub fn runtime_package_name(version: &str) -> String {
    format!("{RUNTIME_PACKAGE}-{version}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Apt,
    Dnf,
    Zypper,
}

impl Manager {
    pub fn install_command(self, version: &str) -> String {
        let package = runtime_package_name(version);
        match self {
            Self::Apt => format!("sudo apt install {package}"),
            Self::Dnf => format!("sudo dnf install {package}"),
            Self::Zypper => format!("sudo zypper install {package}"),
        }
    }

    pub fn repository(self) -> &'static str {
        match self {
            Self::Apt => "https://pkg.paneflow.dev/apt",
            Self::Dnf | Self::Zypper => "https://pkg.paneflow.dev/rpm",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageOffer {
    pub version: String,
    pub package: Package,
    pub bytes: Option<u64>,
    pub unused: Vec<Package>,
}

pub fn find(
    manager: &dyn PackageManager,
    version: &str,
    installed_versions: &[String],
    keep: &[String],
) -> Result<PackageOffer, Error> {
    if let Err(error) = manager.refresh() {
        log::info!("browser runtime: PackageKit could not refresh its package lists: {error}");
    }
    let name = runtime_package_name(version);
    let candidates = manager.resolve(std::slice::from_ref(&name))?;
    let package = candidates
        .iter()
        .find(|package| package.name == name && !package.installed)
        .or_else(|| candidates.iter().find(|package| package.name == name))
        .cloned()
        .ok_or_else(|| Error::NotFound(name.clone()))?;
    let bytes = match manager.download_size(&package) {
        Ok(bytes) => bytes,
        Err(error) => {
            log::info!("browser runtime: PackageKit gave no size for {name}: {error}");
            None
        }
    };
    let unused_names: Vec<String> = installed_versions
        .iter()
        .filter(|installed| installed.as_str() != version && !keep.contains(installed))
        .map(|installed| runtime_package_name(installed))
        .collect();
    let unused = if unused_names.is_empty() {
        Vec::new()
    } else {
        manager
            .resolve(&unused_names)
            .unwrap_or_default()
            .into_iter()
            .filter(|package| package.installed && unused_names.contains(&package.name))
            .collect()
    };
    Ok(PackageOffer {
        version: version.to_string(),
        package,
        bytes,
        unused,
    })
}

pub fn install(
    manager: &dyn PackageManager,
    offer: &PackageOffer,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32),
) -> Result<(), Error> {
    if !offer.package.installed {
        manager.install(std::slice::from_ref(&offer.package), cancel, progress)?;
    }
    if !offer.unused.is_empty()
        && let Err(error) = manager.remove(&offer.unused)
    {
        log::info!("browser runtime: the unused runtime packages stay installed: {error}");
    }
    Ok(())
}
