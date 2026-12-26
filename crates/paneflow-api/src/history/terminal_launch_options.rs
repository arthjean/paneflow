use super::{Revision, tunnels};

pub(super) const REVISION: u32 = tunnels::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
