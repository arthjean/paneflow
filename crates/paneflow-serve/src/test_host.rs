use std::path::Path;
use std::sync::Arc;

use paneflow_host::SessionHost;

use crate::worker::{Launching, RunningWorker};

pub(crate) fn host(home: &Path) -> Arc<SessionHost> {
    SessionHost::open(
        home,
        &paneflow_home::host_endpoint_path(home),
        Default::default(),
    )
    .expect("a host opens in the home")
}

pub(crate) fn open_worker(home: &Path, launching: Launching) -> RunningWorker {
    crate::worker::open_with_build_id(&host(home), "test-build".to_string(), launching)
        .expect("the worker opens")
}

pub(crate) fn open_quiet_worker(home: &Path, launching: Launching) -> RunningWorker {
    let running = crate::worker::assemble(
        &host(home),
        "test-build".to_string(),
        launching,
        paneflow_host::HostTimings::DEFAULT.owner_lock_wait,
    )
    .expect("the worker opens without following its core");
    running.watch_config();
    running
}
