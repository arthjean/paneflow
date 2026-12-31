pub mod bytes;
pub mod client;
pub mod control;
pub mod data;
mod deflate;
pub mod departure;
mod endpoint;
pub mod error;
pub mod http;
pub mod inbox;
pub mod link;
mod memory;
pub mod mux;
mod pool;
pub mod relay;
mod retry;
mod silence;
pub mod tailnet;
pub mod transport;
pub mod ws;

pub use control::{
    Api, CALL_PATH, CONTROL_PATH, CONTROL_SUBPROTOCOL, Call, ClientCard, ClientInfo,
    ConnectedClient, ControlLimits, Delivery, Forwarded, Hub, Service,
};
pub use deflate::COMPRESSION_THRESHOLD;
pub use endpoint::Endpoint;
pub use error::{ApiError, ErrorCode};
pub use http::{FrontDoor, FrontDoorLimits};
pub use memory::{MemoryLimits, PayloadLimits};
pub use pool::{CallLimits, OrderHold, step_aside};
pub use silence::SilenceLimits;
pub use transport::{Duplex, Peer};

#[cfg(test)]
extern crate self as paneflow_wire;

#[cfg(test)]
#[allow(clippy::unwrap_in_result, clippy::panic)]
#[path = "../tests/common/mod.rs"]
mod common;
