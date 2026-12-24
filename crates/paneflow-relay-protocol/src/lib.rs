mod access;
mod address;
mod declaration;
mod identity;

pub use access::PairingSecret;
pub use address::{InvalidAddress, RelayAddress};
pub use declaration::{Answer, Declaration, Invalid, PairingAccess, Refusal, seal, unseal};
pub use identity::Identity;

use std::time::Duration;

pub const DECLARATION_PATH: &str = "v1/declaration";
pub const MAX_DECLARATION_BYTES: usize = 64 * 1024;
pub const MAX_DEVICES: usize = 512;

pub const RENEWAL: Duration = Duration::from_secs(20);
pub const LEASE: Duration = Duration::from_secs(90);
pub const CLOCK_TOLERANCE: Duration = Duration::from_secs(60);
pub const PAIRING_LIFETIME: Duration = Duration::from_secs(300);

pub const REFUSED_DEVICE: &str = "device_not_declared";
pub const REFUSED_PAIRING_SECRET: &str = "pairing_access_invalid";
pub const REFUSED_PAIRING_GUEST: &str = "pairing_access_used";
