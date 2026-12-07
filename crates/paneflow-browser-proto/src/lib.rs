#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

pub mod frame;
pub mod handshake;
pub mod limits;
pub mod message;
pub mod navigation;
#[cfg(windows)]
pub mod pipe;
pub mod profile;
pub mod site;
pub mod surface;
#[cfg(target_os = "macos")]
pub mod surface_port;

pub use frame::{FrameError, decode, encode, read_message, write_message};
pub use handshake::{GpuSupport, Hello, PROTOCOL_VERSION, Refusal, Welcome, check_version};
pub use message::{
    Command, CommandError, ConsoleLevel, Event, ExitReason, FrameDescriptor, HostMessage,
    OriginDecision, Outcome, Permission, PixelFormat, PlaneLayout, Reply, RequestId, TabId,
    WindowMessage,
};
pub use navigation::NavigationRefusal;
pub use profile::{InvalidProfileName, ProfileName};
pub use site::{Certificate, CertificateName, Connection, SiteSecurity};
pub use surface::{
    Cursor, DialogKind, FileMode, HistoryStep, Input, KeyKind, Modifiers, MouseButton, Rect, View,
};

pub const HOST_BINARY_NAME: &str = "paneflow-browser-host";

pub const ENDPOINT_ARG: &str = "--paneflow-endpoint";

pub const PROFILES_ARG: &str = "--paneflow-profiles";

pub const GPU_FRAMES_ARG: &str = "--paneflow-gpu-frames";

pub const SURFACE_PORT_ARG: &str = "--paneflow-surface-port";

pub const READY_LINE: &str = "paneflow-browser-host ready";
