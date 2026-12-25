use super::{Revision, terminal_files};

pub(super) const REVISION: u32 = terminal_files::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision::new(REVISION)
}
