#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

mod binary;
mod environment;
mod frames;
mod sandbox;
mod shared_memory;
mod supervisor;
#[cfg(target_os = "macos")]
mod surfaces;
mod transport;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use paneflow_browser_proto::limits::HOST_IDLE_EXIT;
use paneflow_browser_proto::{CommandError, Event, ExitReason, NavigationRefusal, Reply};

pub use binary::{
    HOST_BINARY_ENV, HostSource, RUNTIME_ENV, dev_build_output, resolve_host_source,
    resolve_host_source_with,
};
pub use environment::host_environment;
pub use frames::{
    BrowserFrame, FrameContent, FrameStats, FrameWaker, GpuHandle, GpuPool, SharedSurface,
};
pub use paneflow_browser_runtime::RuntimeStatus;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use sandbox::descendants;
pub use sandbox::{SandboxReport, sandbox_report};
#[cfg(target_os = "macos")]
pub use sandbox::{command_arguments, command_environment, is_sandboxed};
pub use supervisor::{BrowserClient, INSTALL_COMMAND};
#[cfg(target_os = "macos")]
pub use surfaces::SurfaceHandle;

pub const HOST_START_DEADLINE: Duration = Duration::from_secs(60);

pub const HOST_STOPPED_MESSAGE: &str = "The browser engine stopped. Reload to restart it.";

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub binary: PathBuf,
    pub runtime: Option<paneflow_browser_runtime::Store>,
    pub home: PathBuf,
    pub idle_exit: Duration,
    pub start_deadline: Duration,
    pub window_environment: Vec<(OsString, OsString)>,
}

impl HostConfig {
    pub fn for_home(home: PathBuf) -> Self {
        Self::for_home_with_system(home, None)
    }

    pub fn for_home_with_system(home: PathBuf, system: Option<PathBuf>) -> Self {
        let (binary, runtime) = match resolve_host_source(&home, system) {
            HostSource::Binary(binary) => (binary, None),
            HostSource::Runtime(store) => (store.root().to_path_buf(), Some(store)),
        };
        Self {
            binary,
            runtime,
            home,
            idle_exit: HOST_IDLE_EXIT,
            start_deadline: HOST_START_DEADLINE,
            window_environment: std::env::vars_os().collect(),
        }
    }

    pub fn profiles_dir(&self) -> PathBuf {
        paneflow_home::browser_profiles_dir_in(&self.home)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub pid: u32,
    pub engine: String,
    pub sandbox: bool,
    pub gpu: paneflow_browser_proto::GpuSupport,
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    HostStarted {
        pid: u32,
    },
    HostFailed {
        reason: String,
    },
    HostExited {
        reason: ExitReason,
    },
    HostCrashed {
        reason: String,
    },
    RuntimeRolledBack {
        version: String,
        restored: Option<String>,
        reason: String,
    },
    Browser(Event),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabStatus {
    Starting,
    Loading {
        url: String,
    },
    Loaded {
        url: String,
        http_status: i32,
    },
    AwaitingDecision {
        origin: String,
        url: String,
    },
    Refused {
        url: String,
        refusal: NavigationRefusal,
    },
    Crashed {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

pub struct Ticket(Receiver<Result<Reply, CommandError>>);

impl Ticket {
    fn new(receiver: Receiver<Result<Reply, CommandError>>) -> Self {
        Self(receiver)
    }

    pub fn try_take(&self) -> Option<Result<Reply, CommandError>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(lost_answer())),
        }
    }

    pub fn wait(self, deadline: Duration) -> Result<Reply, CommandError> {
        match self.0.recv_timeout(deadline) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(CommandError::HostUnavailable {
                reason: format!("no answer within {} ms", deadline.as_millis()),
            }),
            Err(RecvTimeoutError::Disconnected) => Err(lost_answer()),
        }
    }
}

fn lost_answer() -> CommandError {
    CommandError::HostUnavailable {
        reason: "the browser client dropped the request".to_string(),
    }
}
