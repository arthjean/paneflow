use super::{Revision, embedded_tailscale};

pub(super) const REVISION: u32 = embedded_tailscale::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
