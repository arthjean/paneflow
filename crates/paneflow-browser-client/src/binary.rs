use std::ffi::OsString;
use std::path::{Path, PathBuf};

use paneflow_browser_proto::HOST_BINARY_NAME;
use paneflow_browser_runtime::Store;

pub const HOST_BINARY_ENV: &str = "PANEFLOW_BROWSER_HOST";

pub const RUNTIME_ENV: &str = "PANEFLOW_BROWSER_RUNTIME";

const INSTALLED_RUNTIME: &str = "installed";

#[derive(Debug, Clone)]
pub enum HostSource {
    Binary(PathBuf),
    Runtime(Store),
}

pub const DEV_BUNDLE_DIR: &str = "browser-host-bundle";

fn executable_name() -> String {
    paneflow_browser_runtime::host_executable_path(HOST_BINARY_NAME)
}

pub fn dev_build_output() -> PathBuf {
    let debug = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(HOST_BINARY_NAME)
        .join("target")
        .join("debug");
    if cfg!(any(target_os = "macos", windows)) {
        debug.join(DEV_BUNDLE_DIR).join(executable_name())
    } else {
        debug.join(executable_name())
    }
}

pub fn engine_files(executable: &Path, bootstrapped: bool) -> Vec<PathBuf> {
    let mut files = vec![executable.to_path_buf()];
    if bootstrapped {
        files.push(executable.with_extension("dll"));
    }
    files
}

pub fn missing_engine_file(executable: &Path, bootstrapped: bool) -> Option<PathBuf> {
    engine_files(executable, bootstrapped)
        .into_iter()
        .find(|file| !file.is_file())
}

pub fn resolve_host_source(home: &Path, system: Option<PathBuf>) -> HostSource {
    resolve_host_source_with(
        home,
        std::env::var_os(HOST_BINARY_ENV),
        std::env::var_os(RUNTIME_ENV),
        cfg!(debug_assertions),
        system,
    )
}

pub fn resolve_host_source_with(
    home: &Path,
    override_path: Option<OsString>,
    runtime: Option<OsString>,
    debug_build: bool,
    system: Option<PathBuf>,
) -> HostSource {
    let installed = || {
        HostSource::Runtime(match system {
            Some(versions) => Store::system(home, versions, HOST_BINARY_NAME),
            None => Store::for_home(home, HOST_BINARY_NAME),
        })
    };
    if !debug_build {
        return installed();
    }
    if runtime.as_deref() == Some(INSTALLED_RUNTIME.as_ref()) {
        return installed();
    }
    HostSource::Binary(
        override_path
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(dev_build_output),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binary(source: HostSource) -> PathBuf {
        match source {
            HostSource::Binary(path) => path,
            HostSource::Runtime(store) => {
                panic!("expected a binary, got {}", store.root().display())
            }
        }
    }

    #[test]
    fn a_debug_build_takes_the_override_first() {
        let home = Path::new("/home/u/.paneflow-dev");
        let resolved = resolve_host_source_with(
            home,
            Some(OsString::from("/opt/host/bin")),
            None,
            true,
            None,
        );
        assert_eq!(binary(resolved), PathBuf::from("/opt/host/bin"));
    }

    #[test]
    fn a_debug_build_without_override_uses_the_host_crate_build_output() {
        let home = Path::new("/home/u/.paneflow-dev");
        for unset in [None, Some(OsString::new())] {
            let resolved = binary(resolve_host_source_with(home, unset, None, true, None));
            assert_eq!(resolved, dev_build_output());
            let debug = Path::new("paneflow-browser-host/target/debug");
            let built = if cfg!(any(target_os = "macos", windows)) {
                debug.join(DEV_BUNDLE_DIR).join(executable_name())
            } else {
                debug.join(executable_name())
            };
            assert!(resolved.ends_with(built));
            assert!(!resolved.starts_with(home));
        }
    }

    #[test]
    fn a_debug_build_uses_the_installed_runtime_only_when_asked() {
        let home = Path::new("/home/u/.paneflow-dev-runtime");
        let HostSource::Runtime(store) =
            resolve_host_source_with(home, None, Some(OsString::from("installed")), true, None)
        else {
            panic!("PANEFLOW_BROWSER_RUNTIME=installed selects the runtime store");
        };
        assert_eq!(store.root(), home.join("browser/runtime"));
        let other = resolve_host_source_with(home, None, Some(OsString::from("yes")), true, None);
        assert!(matches!(other, HostSource::Binary(_)));
    }

    #[test]
    fn a_release_build_uses_the_installed_runtime_and_ignores_the_override() {
        let home = Path::new("/home/u/.paneflow");
        let HostSource::Runtime(store) = resolve_host_source_with(
            home,
            Some(OsString::from("/tmp/evil-host")),
            None,
            false,
            None,
        ) else {
            panic!("a release build always starts the installed runtime");
        };
        assert_eq!(store.root(), home.join("browser/runtime"));
        assert_eq!(store.host_binary_name(), executable_name());
        assert_eq!(
            store.source(),
            paneflow_browser_runtime::RuntimeSource::Home
        );
    }

    #[test]
    fn a_system_package_installation_reads_the_runtime_from_the_system_location() {
        let home = Path::new("/home/u/.paneflow");
        let system = PathBuf::from(paneflow_browser_runtime::SYSTEM_RUNTIME_DIR);
        let HostSource::Runtime(store) =
            resolve_host_source_with(home, None, None, false, Some(system.clone()))
        else {
            panic!("a release build always starts the installed runtime");
        };
        assert_eq!(
            store.source(),
            paneflow_browser_runtime::RuntimeSource::System
        );
        assert_eq!(store.versions_dir(), system);
        assert_eq!(store.root(), home.join("browser/runtime"));
        assert_eq!(
            store.version_dir("0.2.0"),
            Path::new("/usr/lib/paneflow/browser-runtime/0.2.0")
        );
    }
}
