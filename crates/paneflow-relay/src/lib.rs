mod access;
mod admission;
mod budget;
mod certificate;
mod config;
mod connection;
mod discovery;
mod frames;
mod line;
mod relay;
mod report;
mod serve;
mod space;

pub use access::{AccessList, InvalidAccessList};
pub use config::{Config, InvalidConfig, default_path};
pub use serve::{NotReady, Ready};

use std::sync::{Mutex, MutexGuard, PoisonError};

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
