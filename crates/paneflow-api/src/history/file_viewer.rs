use super::{Revision, file_browser};

pub(super) const REVISION: u32 = file_browser::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
