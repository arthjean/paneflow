use super::{Revision, surface_plugins};

pub(super) const REVISION: u32 = surface_plugins::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
