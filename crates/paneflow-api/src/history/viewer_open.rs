use super::{Revision, apple_diagnostics};

pub(super) const REVISION: u32 = apple_diagnostics::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
