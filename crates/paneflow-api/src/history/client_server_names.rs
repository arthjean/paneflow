use super::{Revision, answered_pings};

pub(super) const REVISION: u32 = answered_pings::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
