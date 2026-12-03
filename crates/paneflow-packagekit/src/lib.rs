#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

use std::sync::atomic::AtomicBool;

#[cfg(target_os = "linux")]
mod linux;
mod runtime;

pub use runtime::{
    Manager, PackageOffer, RUNTIME_PACKAGE, find, install as install_runtime, runtime_package_name,
};

pub const SERVICE: &str = "org.freedesktop.PackageKit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub version: String,
    pub arch: String,
    pub installed: bool,
}

impl Package {
    pub fn from_id(id: &str, installed: bool) -> Option<Self> {
        let mut fields = id.split(';');
        let name = fields.next().filter(|name| !name.is_empty())?;
        let version = fields.next()?;
        let arch = fields.next()?;
        let data = fields.next().unwrap_or_default();
        Some(Self {
            id: id.to_string(),
            name: name.to_string(),
            version: version.to_string(),
            arch: arch.to_string(),
            installed: installed || data.starts_with("installed"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("PackageKit is not available on this system ({0})")]
    Unavailable(String),
    #[error("the administrator's authentication was refused or dismissed")]
    NotAuthorized,
    #[error("the installation was cancelled")]
    Cancelled,
    #[error("PackageKit cannot find {0}")]
    NotFound(String),
    #[error("{0}")]
    Failed(String),
}

pub trait PackageManager: Send + Sync {
    fn refresh(&self) -> Result<(), Error>;

    fn resolve(&self, names: &[String]) -> Result<Vec<Package>, Error>;

    fn download_size(&self, package: &Package) -> Result<Option<u64>, Error>;

    fn install(
        &self,
        packages: &[Package],
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), Error>;

    fn remove(&self, packages: &[Package]) -> Result<(), Error>;
}

#[cfg(target_os = "linux")]
pub use linux::PackageKit;

#[cfg(not(target_os = "linux"))]
pub struct PackageKit;

#[cfg(not(target_os = "linux"))]
impl PackageKit {
    pub fn connect() -> Result<Self, Error> {
        Err(Error::Unavailable(
            "PackageKit exists only on Linux".to_string(),
        ))
    }
}

#[cfg(not(target_os = "linux"))]
impl PackageManager for PackageKit {
    fn refresh(&self) -> Result<(), Error> {
        Err(Error::Unavailable("not Linux".to_string()))
    }

    fn resolve(&self, _names: &[String]) -> Result<Vec<Package>, Error> {
        Err(Error::Unavailable("not Linux".to_string()))
    }

    fn download_size(&self, _package: &Package) -> Result<Option<u64>, Error> {
        Err(Error::Unavailable("not Linux".to_string()))
    }

    fn install(
        &self,
        _packages: &[Package],
        _cancel: &AtomicBool,
        _progress: &mut dyn FnMut(u32),
    ) -> Result<(), Error> {
        Err(Error::Unavailable("not Linux".to_string()))
    }

    fn remove(&self, _packages: &[Package]) -> Result<(), Error> {
        Err(Error::Unavailable("not Linux".to_string()))
    }
}

pub const ERROR_PACKAGE_NOT_FOUND: u32 = 8;
pub const ERROR_TRANSACTION_CANCELLED: u32 = 17;
pub const ERROR_NOT_AUTHORIZED: u32 = 48;
pub const EXIT_SUCCESS: u32 = 1;
pub const EXIT_CANCELLED: u32 = 3;

pub fn classify(exit: u32, error: Option<(u32, String)>) -> Result<(), Error> {
    match (exit, error) {
        (EXIT_SUCCESS, None) => Ok(()),
        (_, Some((ERROR_NOT_AUTHORIZED, _))) => Err(Error::NotAuthorized),
        (_, Some((ERROR_TRANSACTION_CANCELLED, _))) | (EXIT_CANCELLED, _) => Err(Error::Cancelled),
        (_, Some((ERROR_PACKAGE_NOT_FOUND, details))) => Err(Error::NotFound(details)),
        (_, Some((_, details))) => Err(Error::Failed(details)),
        (exit, None) => Err(Error::Failed(format!(
            "the PackageKit transaction ended with exit code {exit}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_id_names_the_package_its_version_and_whether_it_is_installed() {
        let available =
            Package::from_id("paneflow-browser-runtime-0.2.0;0.2.0;amd64;paneflow", false).unwrap();
        assert_eq!(available.name, "paneflow-browser-runtime-0.2.0");
        assert_eq!(available.version, "0.2.0");
        assert_eq!(available.arch, "amd64");
        assert!(!available.installed);
        let installed = Package::from_id(
            "paneflow-browser-runtime-0.1.0;0.1.0-1;x86_64;installed:paneflow",
            false,
        )
        .unwrap();
        assert!(installed.installed);
        assert!(Package::from_id(";1;x;y", false).is_none());
        assert!(Package::from_id("name-only", false).is_none());
    }

    #[test]
    fn a_refused_authentication_a_cancellation_and_a_failure_are_told_apart() {
        assert_eq!(classify(EXIT_SUCCESS, None), Ok(()));
        assert_eq!(
            classify(2, Some((ERROR_NOT_AUTHORIZED, "denied".into()))),
            Err(Error::NotAuthorized)
        );
        assert_eq!(
            classify(2, Some((ERROR_TRANSACTION_CANCELLED, String::new()))),
            Err(Error::Cancelled)
        );
        assert_eq!(classify(EXIT_CANCELLED, None), Err(Error::Cancelled));
        assert_eq!(
            classify(2, Some((ERROR_PACKAGE_NOT_FOUND, "x".into()))),
            Err(Error::NotFound("x".into()))
        );
        assert_eq!(
            classify(2, Some((26, "locked".into()))),
            Err(Error::Failed("locked".into()))
        );
        assert!(matches!(classify(2, None), Err(Error::Failed(_))));
    }
}
