use paneflow_relay_protocol::Identity;
use sha2::{Digest, Sha256};
use std::fmt::Display;
use std::sync::atomic::{AtomicU64, Ordering};

static TURNED_AWAY: AtomicU64 = AtomicU64::new(0);

pub(crate) fn say(line: impl Display) {
    eprintln!("{line}");
}

pub(crate) fn nickname(device: &Identity) -> String {
    Sha256::digest(device.as_bytes())[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn turned_away() {
    TURNED_AWAY.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn sum_up_the_turned_away() {
    match TURNED_AWAY.swap(0, Ordering::Relaxed) {
        0 => {}
        count => say(format_args!("turned away {count} times in the last minute")),
    }
}
