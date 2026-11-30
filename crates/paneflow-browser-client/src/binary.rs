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

fn executable_name() -> String {
    format!("{HOST_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX)
}

pub fn dev_build_output() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(HOST_BINARY_NAME)
        .join("target")
        .join("debug")
        .join(executable_name())
}

pub fn resolve_host_source(home: &Path) -> HostSource {
    resolve_host_source_with(
        home,
        std::env::var_os(HOST_BINARY_ENV),
        std::env::var_os(RUNTIME_ENV),
        cfg!(debug_assertions),
    )
}

pub fn resolve_host_source_with(
    home: &Path,
    override_path: Option<OsString>,
    runtime: Option<OsString>,
    debug_build: bool,
) -> HostSource {
    let installed = || HostSource::Runtime(Store::for_home(home, HOST_BINARY_NAME));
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
        let resolved =
            resolve_host_source_with(home, Some(OsString::from("/opt/host/bin")), None, true);
        assert_eq!(binary(resolved), PathBuf::from("/opt/host/bin"));
    }

    #[test]
    fn a_debug_build_without_override_uses_the_host_crate_build_output() {
        let home = Path::new("/home/u/.paneflow-dev");
        for unset in [None, Some(OsString::new())] {
            let resolved = binary(resolve_host_source_with(home, unset, None, true));
            assert_eq!(resolved, dev_build_output());
            assert!(resolved.ends_with(
                Path::new("paneflow-browser-host/target/debug").join(executable_name())
            ));
            assert!(!resolved.starts_with(home));
        }
    }

    #[test]
    fn a_debug_build_uses_the_installed_runtime_only_when_asked() {
        let home = Path::new("/home/u/.paneflow-dev-runtime");
        let HostSource::Runtime(store) =
            resolve_host_source_with(home, None, Some(OsString::from("installed")), true)
        else {
            panic!("PANEFLOW_BROWSER_RUNTIME=installed selects the runtime store");
        };
        assert_eq!(store.root(), home.join("browser/runtime"));
        let other = resolve_host_source_with(home, None, Some(OsString::from("yes")), true);
        assert!(matches!(other, HostSource::Binary(_)));
    }

    #[test]
    fn a_release_build_uses_the_installed_runtime_and_ignores_the_override() {
        let home = Path::new("/home/u/.paneflow");
        let HostSource::Runtime(store) =
            resolve_host_source_with(home, Some(OsString::from("/tmp/evil-host")), None, false)
        else {
            panic!("a release build always starts the installed runtime");
        };
        assert_eq!(store.root(), home.join("browser/runtime"));
        assert_eq!(store.host_binary_name(), executable_name());
    }
}
