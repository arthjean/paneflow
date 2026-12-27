#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

#[cfg(all(test, windows))]
#[path = "../../test_support/administrator_files.rs"]
mod administrator_files;
pub mod declared;
pub mod loader;
pub mod schema;
pub mod session_file;
pub mod watcher;
