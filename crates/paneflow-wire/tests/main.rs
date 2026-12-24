#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(clippy::unwrap_in_result)]
mod common;
#[allow(clippy::unwrap_in_result)]
#[path = "../../test_support/cutting_link.rs"]
mod cutting_link;

mod byte_tunnel;
#[allow(clippy::unwrap_in_result)]
mod bytes;
mod call;
mod control;
mod data_stream;
mod endpoint;
mod frames;
mod front_door;
mod load;
mod memory;
mod mux;
mod retry;
mod silence;
