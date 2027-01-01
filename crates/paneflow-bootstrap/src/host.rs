use paneflow_host::bootstrap::{
    BootstrapError, HostAdoption, HostLifetime, IdleUpdate, PackagedServer, StartupStep,
};
use std::path::{Path, PathBuf};

pub fn prepare(controller: &Path, home: &Path) -> Result<PathBuf, BootstrapError> {
    let executable = paneflow_host::bootstrap::resolve_server_executable(controller)?;
    crate::home::refresh(home, controller);
    let helpers = crate::extract::ensure_binaries_extracted_uncached()
        .map_err(|error| BootstrapError::Prepare(format!("{}: {error:#}", controller.display())))?;
    paneflow_serve::server_copy::publish(home, &executable, &helpers)
        .map_err(BootstrapError::Prepare)
}

pub fn update_idle(
    home: &Path,
    controller: &Path,
    client: &str,
    report: &dyn Fn(StartupStep),
) -> Result<IdleUpdate, BootstrapError> {
    paneflow_host::bootstrap::update_idle_host(home, client, report, || {
        let executable = prepare(controller, home)?;
        let updated_at_ms = paneflow_serve::server_copy::published_at_ms(&executable)
            .map_err(BootstrapError::Prepare)?;
        Ok(PackagedServer {
            executable,
            updated_at_ms,
        })
    })
}

pub fn ensure(
    home: &Path,
    controller: &Path,
    client: &str,
) -> Result<HostAdoption, BootstrapError> {
    ensure_reporting(home, controller, client, &|_| {})
}

pub fn start(
    home: &Path,
    controller: &Path,
    client: &str,
    start: &paneflow_host::bootstrap::HostStart,
) -> Result<HostAdoption, BootstrapError> {
    paneflow_host::bootstrap::ensure_host_as(home, client, start, &|_| {}, || {
        prepare(controller, home)
    })
}

pub fn ensure_reporting(
    home: &Path,
    controller: &Path,
    client: &str,
    report: &dyn Fn(StartupStep),
) -> Result<HostAdoption, BootstrapError> {
    paneflow_host::bootstrap::ensure_host_reporting(
        home,
        client,
        HostLifetime::OutlivesCaller,
        report,
        || prepare(controller, home),
    )
}
