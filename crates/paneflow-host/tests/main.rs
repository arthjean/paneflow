#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(windows)]
#[path = "../../test_support/child.rs"]
mod child;

mod conformance;
mod conpty;
mod ctrl_c;
mod pty_descriptor_inheritance;
mod pty_signals;
mod windows_layer_one;
